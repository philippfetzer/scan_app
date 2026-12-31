//! Tray icon. Waits for the panel button, rarely asks for the status and shows notices.
//! Loads no user interface library, so it needs almost no memory.
use crate::{
    config::{self, Settings},
    device::{self, Condition},
    i18n::{self, t, tf},
    shell::{self, Signal, wide},
    updates,
};
use printer::{
    CancelToken, Error, pairing,
    push_scan::{PushEvent, PushService, Target, Throttle},
    snmp::MaintenanceBox,
};
use std::{
    collections::BTreeMap,
    ptr::{null, null_mut},
    sync::{
        Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU32, Ordering},
        mpsc::{self, RecvTimeoutError, Sender, SyncSender},
    },
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    NetworkManagement::IpHelper::{MIB_IPINTERFACE_ROW, MIB_NOTIFICATION_TYPE, NotifyIpInterfaceChange},
    Networking::WinSock::AF_INET,
    System::{LibraryLoader::*, Registry::*},
    UI::{HiDpi::*, Shell::*, WindowsAndMessaging::*},
};

const WM_ICON: u32 = WM_APP + 1;
const WM_NOTICE: u32 = WM_APP + 2;
const POLL: Duration = Duration::from_secs(6 * 3600);
/// Windows reports network changes and the service reports its own end, so this only catches what both miss
const CHECK: Duration = Duration::from_secs(300);
/// Search for a printer that does not answer: first and longest pause. Away from home the search runs all
/// day, but nothing tells us that a printer was switched on, so the pause must not get too long either.
const RETRY: Duration = Duration::from_secs(20);
const MOST: Duration = Duration::from_secs(300);

static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
static NOTICES: Mutex<Notices> = Mutex::new(Notices::new());
static TIP: Mutex<String> = Mutex::new(String::new());
static EVENTS: Mutex<Option<Sender<Event>>> = Mutex::new(None);

/// A notice about a scan stays for this long before one about a discarded button press may replace it
const STAYS: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, PartialEq, Eq)]
enum About {
    Scan,
    /// A button press that was too fast. Other devices can cause it as well, so it never hides a scan.
    Discarded,
    Other,
}

/// Windows shows one notice at a time.
struct Notices {
    title: String,
    text: String,
    /// What a click on the notice opens
    context: String,
    scanning: bool,
    /// Last notice about a scan
    scan: Option<Instant>,
}

impl Notices {
    const fn new() -> Self {
        Self {
            title: String::new(),
            text: String::new(),
            context: String::new(),
            scanning: false,
            scan: None,
        }
    }

    /// `false` if the notice has to give way.
    fn put(&mut self, about: About, title: &str, text: &str, context: &str, now: Instant) -> bool {
        match about {
            About::Scan => self.scan = Some(now),
            About::Discarded if self.scanning || self.scan.is_some_and(|t| now.duration_since(t) < STAYS) => {
                return false;
            }
            _ => {}
        }
        (self.title, self.text) = (title.into(), text.into());
        // The notice of the last scan can still be clicked in the notification centre
        if about != About::Discarded {
            self.context = context.into();
        }
        true
    }
}

fn notices() -> MutexGuard<'static, Notices> {
    NOTICES.lock().unwrap_or_else(PoisonError::into_inner)
}

enum Event {
    /// Network, settings or power state changed
    Changed,
    Poll,
}

fn tell(e: Event) {
    if let Ok(Some(s)) = EVENTS.lock().as_deref() {
        let _ = s.send(e);
    }
}

fn fill(target: &mut [u16], s: &str) {
    let n = target.len().saturating_sub(1);
    for (a, b) in target.iter_mut().zip(s.encode_utf16().take(n).chain([0])) {
        *a = b;
    }
}

fn light_taskbar() -> bool {
    let (mut v, mut n) = (0u32, 4u32);
    let key = wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    // SAFETY: `v` has room for the four bytes stated in `n`.
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            wide("SystemUsesLightTheme").as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&raw mut v).cast(),
            &raw mut n,
        );
    }
    v == 1
}

fn icon_data(window: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: 1,
        ..Default::default()
    }
}

unsafe fn show_icon(window: HWND, action: NOTIFY_ICON_MESSAGE) {
    // SAFETY: called on the window's thread with a valid window. The shared icon is owned by Windows.
    unsafe {
        let mut d = icon_data(window);
        d.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
        d.uCallbackMessage = WM_ICON;
        let id = if light_taskbar() { 2 } else { 3 };
        let size = GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForSystem());
        d.hIcon = LoadImageW(
            GetModuleHandleW(null()),
            id as *const u16,
            IMAGE_ICON,
            size,
            size,
            LR_SHARED,
        );
        let tip = TIP.lock().map(|t| t.clone()).unwrap_or_default();
        fill(&mut d.szTip, if tip.is_empty() { "Me.Scan" } else { &tip });
        Shell_NotifyIconW(action, &raw const d);
        if action == NIM_ADD {
            d.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            Shell_NotifyIconW(NIM_SETVERSION, &raw const d);
        }
    }
}

unsafe fn menu(window: HWND, x: i32, y: i32) {
    // SAFETY: the menu is destroyed after use, all texts live until AppendMenuW has copied them.
    let choice = unsafe {
        let m = CreatePopupMenu();
        for (id, key) in [
            (1usize, "tray-open"),
            (2, "tray-scan"),
            (3, "tab-device"),
            (4, "tab-settings"),
        ] {
            AppendMenuW(m, MF_STRING, id, wide(t(key)).as_ptr());
        }
        AppendMenuW(m, MF_SEPARATOR, 0, null());
        AppendMenuW(m, MF_STRING, 9, wide(t("tray-exit")).as_ptr());
        SetMenuDefaultItem(m, 1, 0);
        SetForegroundWindow(window);
        let r = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, x, y, 0, window, null());
        DestroyMenu(m);
        r
    };
    match choice {
        1 => shell::start(&[]),
        2 => shell::start(&["scan"]),
        3 => shell::start(&["device"]),
        4 => shell::start(&["settings"]),
        9 => {
            // SAFETY: the window belongs to this thread.
            unsafe { DestroyWindow(window) };
        }
        _ => {}
    }
}

unsafe extern "system" fn window_procedure(w: HWND, m: u32, a: WPARAM, b: LPARAM) -> LRESULT {
    // SAFETY: Windows calls this on the window's thread with valid arguments.
    unsafe {
        match m {
            WM_ICON => match b as u32 & 0xffff {
                NIN_SELECT | 0x401 => shell::start(&["--panel"]),
                WM_CONTEXTMENU => menu(w, i32::from((a & 0xffff) as i16), i32::from((a >> 16 & 0xffff) as i16)),
                NIN_BALLOONUSERCLICK => {
                    let c = notices().context.clone();
                    shell::start(&[&c]);
                }
                _ => {}
            },
            WM_NOTICE => {
                show_icon(w, NIM_MODIFY);
                let mut d = icon_data(w);
                d.uFlags = NIF_INFO;
                d.dwInfoFlags = NIIF_USER | NIIF_LARGE_ICON | NIIF_RESPECT_QUIET_TIME;
                d.hBalloonIcon = LoadIconW(GetModuleHandleW(null()), std::ptr::without_provenance(1));
                let title = {
                    let mut n = notices();
                    fill(&mut d.szInfo, &n.text);
                    std::mem::take(&mut n.title)
                };
                if !title.is_empty() {
                    fill(&mut d.szInfoTitle, &title);
                    Shell_NotifyIconW(NIM_MODIFY, &raw const d);
                }
            }
            WM_SETTINGCHANGE | WM_DPICHANGED => show_icon(w, NIM_MODIFY),
            WM_POWERBROADCAST => {
                if a as u32 == PBT_APMRESUMEAUTOMATIC {
                    tell(Event::Changed);
                }
                return 1;
            }
            WM_DESTROY => {
                let d = icon_data(w);
                Shell_NotifyIconW(NIM_DELETE, &raw const d);
                PostQuitMessage(0);
            }
            // Explorer has restarted: add the icon again
            m if m != 0 && m == TASKBAR_CREATED.load(Ordering::Relaxed) => show_icon(w, NIM_ADD),
            _ => return DefWindowProcW(w, m, a, b),
        }
        0
    }
}

fn post(window: usize) {
    // SAFETY: only queues a message, a window that is already gone is reported as an error.
    unsafe { PostMessageW(window as HWND, WM_NOTICE, 0, 0) };
}

fn notify(window: usize, about: About, title: &str, text: &str, context: &str) {
    if notices().put(about, title, text, context, Instant::now()) {
        post(window);
    }
}

unsafe extern "system" fn network_changed(
    _: *const core::ffi::c_void,
    _: *const MIB_IPINTERFACE_ROW,
    _: MIB_NOTIFICATION_TYPE,
) {
    tell(Event::Changed);
}

pub fn run() -> i32 {
    if !shell::claim("Tray") {
        return 0;
    }
    let (sender, receiver) = mpsc::channel();
    if let Ok(mut e) = EVENTS.lock() {
        *e = Some(sender);
    }
    // SAFETY: plain window setup, all texts live until the calls return.
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let class = wide("Me.Scan.Tray");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(window_procedure),
            hInstance: GetModuleHandleW(null()),
            lpszClassName: class.as_ptr(),
            ..Default::default()
        };
        RegisterClassW(&raw const wc);
        TASKBAR_CREATED.store(
            RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()),
            Ordering::Relaxed,
        );
        // Invisible but real: message-only windows get no broadcasts such as colour changes or an Explorer restart
        let w = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class.as_ptr(),
            class.as_ptr(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            wc.hInstance,
            null(),
        );
        show_icon(w, NIM_ADD);
        let window = w as usize;
        let small = |f: Box<dyn FnOnce() + Send>| std::thread::Builder::new().stack_size(256 * 1024).spawn(f);
        let _ = small(Box::new(move || Keeper::new(window).run(&receiver)));
        let _ = small(Box::new(|| {
            let s = Signal::new("Settings");
            loop {
                s.wait();
                i18n::select(Settings::load().language.as_deref());
                tell(Event::Changed);
            }
        }));
        let mut handle = null_mut();
        NotifyIpInterfaceChange(AF_INET, Some(network_changed), null(), false, &raw mut handle);
        let mut m = MSG::default();
        while GetMessageW(&raw mut m, null_mut(), 0, 0) > 0 {
            TranslateMessage(&raw const m);
            DispatchMessageW(&raw const m);
        }
    }
    0
}

/// Keeps the panel button service alive and watches the printer.
struct Keeper {
    window: usize,
    throttle: Throttle,
    events: SyncSender<PushEvent>,
    service: Option<(PushService, printer::Printer, String)>,
    /// Known problems with their severity, so that each one is announced only when it gets worse
    known: Known,
    port_reported: bool,
}

impl Keeper {
    fn new(window: usize) -> Self {
        let (events, receiver) = mpsc::sync_channel(4);
        let _ = std::thread::Builder::new().stack_size(256 * 1024).spawn(move || {
            while let Ok(e) = receiver.recv() {
                match e {
                    // On a thread of its own, so that other events are not reported only after the scan
                    PushEvent::Pressed(target, permit) => {
                        let scan = std::thread::Builder::new().stack_size(256 * 1024).spawn(move || {
                            pressed(window, target);
                            drop(permit);
                            tell(Event::Poll);
                        });
                        if scan.is_err() {
                            notify(window, About::Scan, t("push-failed"), t("error-system"), "");
                        }
                    }
                    PushEvent::Discarded(_) => {
                        notify(window, About::Discarded, t("push-title"), t("push-discarded"), "")
                    }
                    PushEvent::Stopped => tell(Event::Changed),
                }
            }
        });
        Self {
            window,
            throttle: Throttle::default(),
            events,
            service: None,
            known: std::fs::read(Self::file())
                .ok()
                .and_then(|t| serde_json::from_slice(&t).ok())
                .unwrap_or_default(),
            port_reported: false,
        }
    }

    fn file() -> std::path::PathBuf {
        config::data_folder().join("notices.json")
    }

    fn run(mut self, receiver: &mpsc::Receiver<Event>) {
        device::close_forgotten_jobs(false);
        let mut poll = Instant::now();
        let mut retry = RETRY;
        let mut look = Instant::now();
        loop {
            let ready = self.keep_service();
            if Instant::now() >= poll {
                poll = Instant::now() + if self.poll() { POLL } else { Duration::from_secs(1800) };
            }
            // Every check wakes the printer as well, so they become rarer while it is switched off
            let interval = match (ready, self.service.is_some()) {
                (false, _) => retry,
                (_, true) => CHECK,
                _ => POLL,
            };
            retry = if ready { RETRY } else { longer(retry) };
            if Instant::now() >= look
                && updates::is_due()
                && let Some(version) = shell::run_task(&["--check-update"]).filter(|v| !v.is_empty())
            {
                let (title, text) = if version == updates::UNTRUSTED {
                    (t("updates").to_owned(), t("update-untrusted"))
                } else {
                    (tf("update-available", &[("version", &version)]), t("update-text"))
                };
                notify(self.window, About::Other, &title, text, "settings");
            }
            if Instant::now() >= look {
                look = Instant::now() + POLL;
            }
            let wait = poll.saturating_duration_since(Instant::now()).min(interval);
            match receiver.recv_timeout(wait) {
                Ok(Event::Changed) => {
                    // Several changes usually arrive together, and a network needs a moment to work
                    std::thread::sleep(Duration::from_secs(3));
                    while receiver.try_recv().is_ok() {}
                    poll = Instant::now();
                    retry = RETRY;
                    self.check_service();
                }
                Ok(Event::Poll) => poll = Instant::now(),
                Err(RecvTimeoutError::Timeout) => self.check_service(),
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    /// Ends the service if the settings, the address or the network no longer match.
    fn check_service(&mut self) {
        let s = Settings::load();
        let same = self.service.as_ref().is_some_and(|(service, p, name)| {
            s.panel_button
                && *name == s.name()
                && s.printer.as_ref().and_then(config::Paired::printer).as_ref() == Some(p)
                && printer::push_scan::own_address(p.ip).is_ok_and(|ip| service.healthy_at(ip))
        });
        if !same {
            self.service = None;
        } else if let Some((_, p, _)) = &self.service
            && !proven(p)
        {
            self.service = None;
        }
    }

    /// `true` if the button works or is switched off on purpose.
    fn keep_service(&mut self) -> bool {
        let s = Settings::load();
        let Some(p) = s.printer.as_ref().and_then(config::Paired::printer) else {
            return true;
        };
        if !s.panel_button || self.service.is_some() {
            return true;
        }
        // Listen only where the printer has proven itself with its certificate, never in foreign networks
        let p = if proven(&p) {
            p
        } else {
            match pairing::find_again(&p, &CancelToken::new()) {
                Ok(found) => {
                    device::remember_address(&found);
                    found
                }
                Err(_) => return false,
            }
        };
        match PushService::start(&p, &s.name(), &self.throttle, self.events.clone()) {
            Ok(service) => {
                self.service = Some((service, p, s.name()));
                self.port_reported = false;
                config::log("panel button ready");
                true
            }
            Err(e) => {
                config::log(&format!("panel button: {e}"));
                if e == Error::PortInUse && !self.port_reported {
                    self.port_reported = true;
                    notify(
                        self.window,
                        About::Other,
                        t("push-not-ready"),
                        t("error-port"),
                        "settings",
                    );
                }
                false
            }
        }
    }

    fn tip(&self, text: String) {
        if let Ok(mut tip) = TIP.lock() {
            *tip = text;
        }
        post(self.window);
    }

    fn remember(&mut self, now: Known) {
        if now != self.known {
            self.known = now;
            if let Ok(t) = serde_json::to_vec(&self.known) {
                let _ = document::files::replace(&Self::file(), &t);
            }
        }
    }

    fn poll(&mut self) -> bool {
        // Settings that cannot be read say nothing about the printer
        let Ok(settings) = Settings::try_load() else {
            return false;
        };
        let printer = settings.printer.map(|p| p.fingerprint).unwrap_or_default();
        if self.known.printer != printer {
            self.tip(String::new());
            self.remember(Known {
                printer,
                ..Known::default()
            });
        }
        if self.known.printer.is_empty() {
            return false;
        }
        let Ok(c) = device::condition(&CancelToken::new()) else {
            return false;
        };
        self.tip(summary(&c));
        let found = problems(&c);
        let worse: Vec<&(String, u8, String)> = found
            .iter()
            .filter(|(k, level, _)| self.known.problems.get(k).is_none_or(|old| level > old))
            .collect();
        if Settings::load().warnings
            && let Some(text) = worse.iter().map(|p| p.2.as_str()).reduce(|a, _| a)
        {
            let all = if worse.len() == 1 {
                text.to_owned()
            } else {
                worse.iter().map(|p| p.2.as_str()).collect::<Vec<_>>().join("\n")
            };
            notify(self.window, About::Other, t("warning-title"), &all, "device");
        }
        self.remember(Known {
            printer: self.known.printer.clone(),
            problems: still_known(&self.known.problems, &found, &c),
        });
        true
    }
}

/// What the user has been told already, and about which printer
#[derive(Default, PartialEq, serde::Serialize, serde::Deserialize)]
struct Known {
    /// Fingerprint of its certificate, empty without a printer
    printer: String,
    problems: BTreeMap<String, u8>,
}

fn longer(pause: Duration) -> Duration {
    (pause * 2).min(MOST)
}

/// The problems to remember. One that the printer says nothing about this time, for example because a packet got lost,
/// stays known. Otherwise it would be announced again.
fn still_known(old: &BTreeMap<String, u8>, found: &[(String, u8, String)], c: &Condition) -> BTreeMap<String, u8> {
    let silent = |problem: &str| match problem.strip_prefix("ink ") {
        Some(name) => !c.status.ink.iter().any(|i| i.name == name && i.percent.is_some()),
        None => c.maintenance == MaintenanceBox::Unknown,
    };
    old.iter()
        .filter(|(k, _)| silent(k))
        .map(|(k, level)| (k.clone(), *level))
        .chain(found.iter().map(|(k, level, _)| (k.clone(), *level)))
        .collect()
}

/// Does the paired printer answer at this address with its certificate?
fn proven(p: &printer::Printer) -> bool {
    pairing::from_suggestions(p, [p.ip], &CancelToken::new()).is_ok()
}

fn summary(c: &Condition) -> String {
    let ink = c
        .status
        .ink
        .iter()
        .filter_map(|i| {
            Some(format!(
                "{} {}",
                crate::ui::ink_name(&i.name),
                crate::format::percent(i.percent?.into())
            ))
        })
        .collect::<Vec<_>>()
        .join("\n");
    format!("ET-2950\n{ink}")
}

/// Cause, severity and text
fn problems(c: &Condition) -> Vec<(String, u8, String)> {
    let mut out = Vec::new();
    for i in &c.status.ink {
        let level = match i.percent {
            Some(0..=5) => 2,
            Some(6..=15) => 1,
            _ => continue,
        };
        let name = crate::ui::ink_name(&i.name);
        out.push((format!("ink {}", i.name), level, tf("warning-ink", &[("colour", name)])));
    }
    match c.maintenance {
        MaintenanceBox::NearlyFull => out.push(("box".into(), 1, t("warning-box-soon").into())),
        MaintenanceBox::Full => out.push(("box".into(), 2, t("warning-box-full").into())),
        _ => {}
    }
    out
}

fn pressed(window: usize, target: Target) {
    let notify = |title, text, context: &str| notify(window, About::Scan, title, text, context);
    notices().scanning = true;
    let kind = match target {
        Target::Jpeg => "jpeg",
        Target::Pdf => "pdf",
        Target::Preview => "preview",
    };
    config::log(&format!("button pressed: {kind}"));
    notify(t("push-title"), t("push-running"), "");
    let line = shell::run_task(&["--push", kind]).unwrap_or_default();
    config::log(line.split(' ').next().unwrap_or_default());
    match line.split_once(' ') {
        Some(("ok", id)) if target == Target::Preview => shell::start(&["session", id]),
        Some(("ok", id)) => notify(t("push-saved"), t("push-saved-text"), &format!("session:{id}")),
        Some(("empty", id)) => notify(t("push-kept"), t("no-text"), &format!("session:{id}")),
        Some(("language", id)) => notify(t("push-kept"), t("error-recognition"), &format!("session:{id}")),
        Some(("kept", id)) => notify(t("push-kept"), t("push-kept-text"), &format!("session:{id}")),
        Some(("error", text)) => notify(t("push-failed"), text, ""),
        _ => notify(t("push-failed"), t("error-system"), ""),
    }
    notices().scanning = false;
}

#[cfg(test)]
mod tests {
    use super::*;
    use printer::ipp::{Ink, PrinterState, Status};

    fn condition(percent: Option<u8>, maintenance: MaintenanceBox) -> Condition {
        Condition {
            status: Status {
                state: PrinterState::Idle,
                accepts_jobs: true,
                reasons: Vec::new(),
                ink: vec![Ink {
                    name: "Black".into(),
                    percent,
                }],
                paper: None,
            },
            maintenance,
        }
    }

    #[test]
    fn a_missing_value_does_not_repeat_a_warning() {
        let check = |old: &BTreeMap<String, u8>, c: &Condition| still_known(old, &problems(c), c);
        let bad = condition(Some(10), MaintenanceBox::NearlyFull);
        let known = check(&BTreeMap::new(), &bad);
        assert_eq!(known.len(), 2);
        assert_eq!(check(&known, &condition(None, MaintenanceBox::Unknown)), known);
        // Refilled and replaced
        assert!(check(&known, &condition(Some(90), MaintenanceBox::Good)).is_empty());
        let worse = check(&known, &condition(Some(3), MaintenanceBox::Unknown));
        assert_eq!(worse.into_values().collect::<Vec<_>>(), [1, 2]);
    }

    #[test]
    fn a_discarded_press_never_hides_a_scan() {
        let (mut n, s) = (Notices::new(), Instant::now());
        let after = |i| s + Duration::from_secs(i);
        assert!(n.put(About::Discarded, "fast", "", "", s));
        n.scanning = true;
        assert!(n.put(About::Scan, "running", "", "", s));
        assert!(!n.put(About::Discarded, "fast", "", "", after(100)));
        assert!(n.put(About::Scan, "saved", "", "session:1", after(101)));
        n.scanning = false;
        assert!(!n.put(About::Discarded, "fast", "", "", after(130)));
        assert_eq!((n.title.as_str(), n.context.as_str()), ("saved", "session:1"));
        assert!(n.put(About::Discarded, "fast", "", "", after(131)));
        assert_eq!((n.title.as_str(), n.context.as_str()), ("fast", "session:1"));
    }

    #[test]
    fn search_becomes_rare() {
        let pauses: Vec<Duration> = std::iter::successors(Some(RETRY), |p| Some(longer(*p)))
            .take(100)
            .collect();
        assert!(pauses[..4].iter().sum::<Duration>() <= Duration::from_secs(300));
        assert_eq!(pauses[99], MOST);
    }
}
