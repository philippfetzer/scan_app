//! The main window: one component with the state, one file per page.
mod art;
mod device;
mod editor;
mod export;
mod home;
pub mod panel;
mod parts;
mod print;
mod sessions;
mod settings;

use crate::{
    config::{self, Paired, Settings},
    device::{self as machine, Condition},
    i18n::{self, t, tf},
    shell::{self, Pick, Signal},
    updates,
};
use document::{pdf::Traits, session::Store};
use editor::Editor;
use export::Form;
use parts::*;
use print::PrintJob;
use printer::{
    CancelToken,
    discovery::Suggestion,
    escl::{Area, Phase, Scan},
    ipp::JobState,
    pairing::{self, Pairing},
};
use std::{net::Ipv4Addr, path::PathBuf, time::Duration};
use windows_reactor::*;

fn ticket() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

type Change<T> = Box<dyn FnOnce(&mut T) + Send>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Home,
    Scan,
    Print,
    Device,
    Settings,
}

const TABS: [(Tab, &str, &str); 5] = [
    (Tab::Home, "home", "\u{e80f}"),
    (Tab::Scan, "scan", "\u{e8fe}"),
    (Tab::Print, "print", "\u{e749}"),
    (Tab::Device, "device", "\u{e90f}"),
    (Tab::Settings, "settings", "\u{e713}"),
];

/// What happens with a scan when it arrives
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Purpose {
    NewPage,
    Replace,
    Copy,
    CardFront,
    CardBack,
}

#[derive(Clone, PartialEq)]
enum Dialog {
    DeleteSession(String, String),
    NozzleCheck,
    TurnCard,
    Unpair,
    EnablePanel,
}

#[derive(Clone)]
enum Action {
    Undo,
    ShowFile(PathBuf),
    KeepScan,
    Update,
}

/// What the settings page says about updates
#[derive(Clone, Copy, PartialEq, Eq)]
enum Search {
    Idle,
    Checking,
    Latest,
    Loading,
}

struct Notice {
    severity: InfoBarSeverity,
    text: String,
    action: Option<Action>,
}

pub enum Msg {
    Tab(Tab),
    Request(String),
    Size(WindowSize),
    Refresh,
    Condition(Result<Condition, printer::Error>),
    CloseNotice,
    NoticeAction,
    Dialog(ContentDialogResult),
    // Pairing
    Search,
    Found(Vec<Suggestion>),
    Address(String),
    Pair(Option<Ipv4Addr>),
    Paired(Result<Pairing, printer::Error>),
    AskUnpair,
    // Sessions
    New,
    AskDelete(String, String),
    CloseSession,
    Reviewed,
    Save,
    // Scanning
    Scan(Purpose),
    Phase(Phase),
    Scanned(editor::Target, Result<Scan, printer::Error>),
    CancelScan,
    Tick(u64),
    Edit(editor::Edit),
    // Export
    OpenExport,
    CloseExport,
    Export(Change<Form>),
    Pick(Pick),
    Picked(Pick, Option<u64>, Option<PathBuf>),
    Inspected(u64, Result<export::Inspection, document::Error>),
    RunExport(export::Kind),
    Progress(u64, usize),
    Exported(export::Job, Result<export::Output, document::Error>),
    // Printing
    PrintForm(Change<print::Form>),
    PrintSession,
    Sheet(u64, Option<(EncodedImage, u32)>),
    Cover(sessions::Cover),
    Print,
    PrintProgress(JobState),
    Printed(Result<(), String>),
    CancelPrint,
    AskNozzleCheck,
    NozzleSent,
    NozzleAnswer(bool),
    // Settings
    Set(Change<Settings>),
    Autostart(bool),
    Firewall,
    Rules(u64, Option<bool>),
    ShowLog,
    // Updates
    CheckUpdate,
    UpdateChecked(Result<Option<String>, update::Error>),
    Update,
    UpdateStarted(Result<(), update::Error>),
    SkipUpdate,
}

struct Main {
    settings: Settings,
    store: Option<Store>,
    tab: Tab,
    size: WindowSize,
    condition: Option<Condition>,
    /// Text why the printer cannot be reached
    trouble: Option<String>,
    checking: bool,
    notice: Option<Notice>,
    dialog: Option<Dialog>,
    searching: bool,
    found: Option<Vec<Suggestion>>,
    address: String,
    sessions: Vec<document::session::Summary>,
    covers: sessions::Covers,
    editor: Option<Editor>,
    export: Option<Form>,
    scanning: Option<(CancelToken, Phase)>,
    /// Could not be saved, for example because the disk is full. Kept until it works.
    unsaved: Option<(editor::Target, Scan)>,
    print: print::Form,
    job: Option<PrintJob>,
    nozzle: Option<Option<bool>>,
    text_languages: Vec<String>,
    rules: (u64, Option<Option<bool>>),
    update: Search,
    /// Version that can be installed
    offer: Option<String>,
}

pub fn ink_name(name: &str) -> &'static str {
    let n = name.to_ascii_lowercase();
    t(if n.contains("cyan") {
        "ink-cyan"
    } else if n.contains("magenta") {
        "ink-magenta"
    } else if n.contains("yellow") {
        "ink-yellow"
    } else {
        "ink-black"
    })
}

fn update_error(e: update::Error) -> &'static str {
    t(match e {
        update::Error::Offline => "update-offline",
        update::Error::Untrusted => "update-untrusted",
        update::Error::Storage => "update-failed",
    })
}

/// Starts the window or hands the request to the one that is already open.
pub fn run(args: &[String]) -> i32 {
    let request = args.join(" ");
    if !shell::claim("Window") {
        shell::send_request(&request);
        return 0;
    }
    if Settings::load().printer.is_some() {
        shell::start(&["--tray"]);
    }
    match App::run_component::<Main>(request) {
        Ok(()) => 0,
        Err(e) => {
            config::log(&format!("window: {e}"));
            1
        }
    }
}

type Ctx<'a> = ComponentContext<'a, Main>;

impl Main {
    fn handle(&mut self, message: Msg, c: &Ctx) {
        match message {
            Msg::Tab(tab) => {
                if self.tab != tab {
                    self.go(tab, c);
                }
            }
            Msg::Request(r) => {
                let _ = c.activate_window();
                self.request(&r, c);
            }
            Msg::Size(s) => self.size = s,
            Msg::Refresh => self.refresh(c),
            Msg::Condition(r) => {
                self.checking = false;
                match r {
                    Ok(s) => {
                        self.condition = Some(s);
                        self.trouble = None;
                        // The address may have changed
                        self.settings.printer = Settings::load().printer;
                    }
                    Err(e) => self.trouble = Some(i18n::printer_error(&e)),
                }
            }
            Msg::CloseNotice => self.notice = None,
            Msg::NoticeAction => match self.notice.take().and_then(|n| n.action) {
                Some(Action::Undo) => self.edit(editor::Edit::Undo, c),
                Some(Action::ShowFile(p)) => shell::show_in_folder(&p),
                Some(Action::KeepScan) => self.keep_scan(c),
                Some(Action::Update) => self.install_update(c),
                None => {}
            },
            Msg::Dialog(r) => self.dialog_closed(r, c),
            Msg::Search => {
                self.searching = true;
                self.found = None;
                c.spawn_background(|_| {
                    Msg::Found(
                        printer::discovery::discover(Duration::from_secs(4), &CancelToken::new()).unwrap_or_default(),
                    )
                });
            }
            Msg::Found(f) => {
                self.searching = false;
                self.found = Some(f);
            }
            Msg::Address(a) => self.address = a,
            Msg::Pair(ip) => match ip.or_else(|| self.address.trim().parse().ok()) {
                Some(ip) => {
                    self.searching = true;
                    self.notice = None;
                    c.spawn_background(move |_| {
                        Msg::Paired(pairing::pair(ip, printer::Ports::default(), &CancelToken::new()))
                    });
                }
                None => self.fail(t("pair-address-invalid")),
            },
            Msg::Paired(r) => {
                self.searching = false;
                match r {
                    Ok(p) => {
                        self.settings.printer = Some(Paired {
                            ip: p.printer.ip.to_string(),
                            uuid: p.printer.uuid,
                            fingerprint: p.printer.fingerprint.to_string(),
                            model: p.model,
                        });
                        self.save_settings();
                        shell::start(&["--tray"]);
                        self.refresh(c);
                    }
                    Err(e) => self.fail(i18n::printer_error(&e)),
                }
            }
            Msg::AskUnpair if self.job.is_none() && self.scanning.is_none() && self.print.card.is_none() => {
                self.dialog = Some(Dialog::Unpair)
            }
            Msg::AskUnpair => self.fail(t("error-busy")),
            Msg::New => {
                if self.close_session() {
                    self.tab = Tab::Scan;
                    self.scan(Purpose::NewPage, c);
                }
            }
            Msg::AskDelete(id, name) => self.dialog = Some(Dialog::DeleteSession(id, name)),
            Msg::CloseSession => {
                if self.scanning.is_none() {
                    self.close_session();
                }
            }
            Msg::Reviewed => {
                if let Some(e) = &mut self.editor
                    && let Err(err) = e.session.change(|d| {
                        d.needs_review = false;
                        Ok(())
                    })
                {
                    self.fail(i18n::document_error(&err));
                }
            }
            Msg::Save => {
                if let Some(Err(e)) = self.editor.as_mut().map(Editor::flush) {
                    self.fail(i18n::document_error(&e));
                }
            }
            Msg::Scan(p) => self.scan(p, c),
            Msg::Phase(p) => {
                if let Some(s) = &mut self.scanning {
                    s.1 = p;
                }
            }
            Msg::Scanned(p, r) => self.scanned(p, r, c),
            Msg::CancelScan => {
                if let Some((cancel, _)) = &self.scanning {
                    cancel.cancel();
                }
                if let Some(e) = &mut self.editor {
                    e.stop_timer();
                }
            }
            Msg::Tick(id) => {
                if self.tab == Tab::Scan
                    && self.export.is_none()
                    && self.editor.as_mut().is_some_and(|e| e.tick_id == id && e.tick(c))
                {
                    self.scan(Purpose::NewPage, c);
                }
            }
            Msg::Edit(e) => self.edit(e, c),
            Msg::OpenExport => self.open_export(c),
            Msg::CloseExport => self.export = None,
            Msg::Export(change) => {
                if let Some(f) = self.export.as_mut().filter(|f| f.running.is_none()) {
                    change(f);
                }
            }
            Msg::Pick(what) => {
                let dialog = self.export.as_ref().map(|f| f.dialog);
                let done = c.completion();
                let _ = c.run_window(move |w| {
                    let owner = w.as_raw() as isize;
                    std::thread::spawn(move || {
                        let _ = done.complete(Msg::Picked(what, dialog, shell::pick(owner, what)));
                    });
                    Msg::Save
                });
            }
            Msg::Picked(what, dialog, Some(path)) if dialog == self.export.as_ref().map(|f| f.dialog) => {
                self.picked(what, path, c);
            }
            Msg::Picked(..) => {}
            Msg::Inspected(id, r) => {
                if let Some(f) = self
                    .export
                    .as_mut()
                    .filter(|f| f.inspection == id && f.append.is_some())
                {
                    f.inspected = Some(r);
                }
            }
            Msg::RunExport(kind) => self.run_export(kind, c),
            Msg::Progress(id, n) => {
                if let Some(f) = self.export.as_mut().filter(|f| f.job == id && f.running.is_some()) {
                    f.running = Some(n);
                }
            }
            Msg::Exported(job, r) => self.exported(job, r),
            Msg::PrintForm(change) => {
                let old = (self.print.colour, self.print.password.clone());
                change(&mut self.print);
                if old != (self.print.colour, self.print.password.clone()) {
                    self.preview_sheet(c);
                }
            }
            Msg::Sheet(number, picture) => self.sheet_ready(number, picture),
            Msg::Cover(m) => self.covered(m, c),
            Msg::PrintSession => {
                self.print.source = self
                    .editor
                    .as_ref()
                    .filter(|e| !e.session.data.needs_review)
                    .map(|e| print::Source::Session(e.pages()));
                self.export = None;
                self.go(Tab::Print, c);
            }
            Msg::Print => {
                if let Some(s) = self.print.source.clone() {
                    self.start_print(s, c);
                }
            }
            Msg::PrintProgress(s) => {
                if let Some(j) = &mut self.job {
                    j.state = Some(s);
                }
            }
            Msg::Printed(r) => {
                self.job = None;
                match r {
                    Ok(()) => self.say(InfoBarSeverity::Success, t("print-done"), None),
                    Err(e) => self.fail(e),
                }
                self.refresh(c);
            }
            Msg::CancelPrint => {
                if let Some(j) = &mut self.job {
                    j.stopping = true;
                    j.cancel.cancel();
                }
            }
            Msg::AskNozzleCheck => self.dialog = Some(Dialog::NozzleCheck),
            Msg::NozzleSent => {
                self.job = None;
                self.nozzle = Some(None);
            }
            Msg::NozzleAnswer(answer) => self.nozzle = Some(Some(answer)),
            Msg::Set(change) => {
                let old = self.settings.clone();
                change(&mut self.settings);
                // Our own rule has to exist before the tray starts to listen. Otherwise Windows asks by itself and
                // then creates a rule for every port and every address.
                if self.settings.panel_button && !old.panel_button {
                    self.settings.panel_button = false;
                    self.dialog = Some(Dialog::EnablePanel);
                    return;
                }
                if !self.settings.panel_button && old.panel_button {
                    if !shell::request_firewall_rule(false) {
                        self.fail(t("firewall-declined"));
                    }
                    self.inspect_rules(c);
                }
                if self.settings != old {
                    i18n::select(self.settings.language.as_deref());
                    self.save_settings();
                }
            }
            Msg::Autostart(on) => shell::set_autostart(on),
            Msg::Firewall => {
                if !shell::request_firewall_rule(self.settings.panel_button) {
                    self.fail(t("firewall-declined"));
                }
                self.inspect_rules(c);
            }
            Msg::Rules(id, result) => {
                if id == self.rules.0 {
                    self.rules.1 = Some(result);
                }
            }
            Msg::ShowLog => shell::open(&config::data_folder()),
            Msg::CheckUpdate if self.update != Search::Loading => {
                self.update = Search::Checking;
                c.spawn_background(|_| Msg::UpdateChecked(updates::check()));
            }
            Msg::CheckUpdate => {}
            Msg::UpdateChecked(r) => {
                self.update = Search::Idle;
                match r {
                    Ok(None) => {
                        self.update = Search::Latest;
                        self.offer = None;
                    }
                    Ok(found) => self.offer = found,
                    Err(e) => self.fail(update_error(e)),
                }
            }
            Msg::Update => self.install_update(c),
            // The installer closes this window
            Msg::UpdateStarted(Ok(())) => {}
            Msg::UpdateStarted(Err(e)) => {
                self.update = Search::Idle;
                self.fail(update_error(e));
            }
            Msg::SkipUpdate => {
                updates::skip();
                self.offer = None;
            }
        }
    }

    /// Never while something is running that would get lost.
    fn install_update(&mut self, c: &Ctx) {
        if self.update == Search::Loading {
            return;
        }
        let exporting = self.export.as_ref().is_some_and(|f| f.running.is_some());
        if self.scanning.is_some() || self.job.is_some() || self.unsaved.is_some() || exporting {
            return self.fail(t("update-busy"));
        }
        if let Some(Err(e)) = self.editor.as_mut().map(Editor::flush) {
            return self.fail(i18n::document_error(&e));
        }
        self.update = Search::Loading;
        self.notice = None;
        let session = self.editor.as_ref().map(|e| e.session.id());
        c.spawn_background(move |_| Msg::UpdateStarted(updates::install(session)));
    }

    fn say(&mut self, severity: InfoBarSeverity, text: impl Into<String>, action: Option<Action>) {
        self.notice = Some(Notice {
            severity,
            text: text.into(),
            action,
        });
    }

    fn fail(&mut self, text: impl Into<String>) {
        self.say(InfoBarSeverity::Error, text, None);
    }

    fn refresh(&mut self, c: &Ctx) {
        if self.checking || self.settings.printer.is_none() {
            return;
        }
        self.checking = true;
        c.spawn_background(|_| Msg::Condition(machine::condition(&CancelToken::new())));
    }

    fn reload_sessions(&mut self) {
        self.sessions = self.store.as_ref().map(Store::list).unwrap_or_default();
    }

    fn save_settings(&mut self) {
        if let Err(e) = self.settings.save() {
            self.settings = Settings::load();
            i18n::select(self.settings.language.as_deref());
            self.fail(i18n::document_error(&e));
            return;
        }
        shell::settings_changed();
    }

    fn request(&mut self, what: &str, c: &Ctx) {
        let (word, rest) = what.split_once([' ', ':']).unwrap_or((what, ""));
        match word {
            "scan" => {
                self.export = None;
                self.go(Tab::Scan, c);
            }
            "print" | "copy" => {
                self.print.what = if word == "copy" {
                    print::What::Copy
                } else {
                    print::What::Document
                };
                self.go(Tab::Print, c);
            }
            "sessions" => {
                if self.close_session() {
                    self.go(Tab::Scan, c);
                }
            }
            "device" => self.go(Tab::Device, c),
            "settings" => self.go(Tab::Settings, c),
            "session" => {
                self.go(Tab::Scan, c);
                self.open(rest, c);
            }
            _ => {}
        }
    }

    fn inspect_rules(&mut self, c: &Ctx) {
        let id = ticket();
        self.rules = (id, None);
        c.spawn_background(move |_| Msg::Rules(id, shell::firewall_rules()));
    }

    fn go(&mut self, tab: Tab, c: &Ctx) {
        if tab != Tab::Scan
            && let Some(e) = &mut self.editor
        {
            e.stop_timer();
        }
        self.tab = tab;
        if tab == Tab::Settings {
            self.inspect_rules(c);
        }
        self.reload_sessions();
        if tab == Tab::Print {
            self.preview_sheet(c);
        }
        if matches!(tab, Tab::Home | Tab::Device) {
            self.refresh(c);
        }
    }

    fn open(&mut self, id: &str, c: &Ctx) {
        if self.editor.as_ref().is_some_and(|e| e.session.id() == id) {
            return;
        }
        let Some(store) = self.store.clone() else { return };
        if !self.close_session() {
            return;
        }
        match store.open(id) {
            Ok(s) => {
                self.export = None;
                let mut e = Editor::new(s, store);
                e.refresh(c);
                self.editor = Some(e);
            }
            Err(e) => self.fail(i18n::document_error(&e)),
        }
    }

    fn invalidate_print(&mut self) {
        if matches!(self.print.source, Some(print::Source::Session(_))) {
            self.print.source = None
        }
    }

    fn close_session(&mut self) -> bool {
        if self.scanning.is_some() || self.unsaved.is_some() {
            self.say(
                InfoBarSeverity::Warning,
                t("scan-running"),
                self.unsaved.is_some().then_some(Action::KeepScan),
            );
            return false;
        }
        if let Some(Err(e)) = self.editor.as_mut().map(Editor::flush) {
            self.fail(i18n::document_error(&e));
            return false;
        }
        self.invalidate_print();
        self.editor = None;
        self.export = None;
        self.reload_sessions();
        true
    }

    fn scan(&mut self, purpose: Purpose, c: &Ctx) {
        if self.scanning.is_some() || self.job.is_some() {
            return;
        }
        if self.unsaved.is_some() {
            return self.keep_scan(c);
        }
        if self.settings.printer.is_none() {
            self.tab = Tab::Home;
            return;
        }
        if let Some(e) = &mut self.editor {
            e.stop_timer();
        }
        self.notice = None;
        let cancel = CancelToken::new();
        self.scanning = Some((cancel.clone(), Phase::Waiting));
        let progress = c.completion();
        let copy = matches!(purpose, Purpose::Copy | Purpose::CardFront | Purpose::CardBack);
        let (dpi, colour) = if copy {
            (300, self.print.colour)
        } else {
            (self.settings.dpi, self.settings.colour)
        };
        let mut target = editor::Target {
            purpose,
            session: self.editor.as_ref().map(|e| e.session.id()),
            page: self
                .editor
                .as_ref()
                .and_then(Editor::page)
                .filter(|_| purpose == Purpose::Replace)
                .map(|p| p.id.clone()),
            dpi,
            wish: crate::correct::Wish::of(&self.settings),
            analysis: None,
        };
        c.spawn_background(move |_| {
            let area = if crate::format::letter_paper() {
                Area::LETTER
            } else {
                Area::A4
            };
            let result = machine::scan(dpi, colour, area, false, &cancel, |p| {
                let _ = progress.clone().complete(Msg::Phase(p));
            });
            if !copy && let Ok(scan) = &result {
                // Retain the checked scan even if analysis fails.
                let _ = target.analyse(&scan.jpeg);
            }
            Msg::Scanned(target, result)
        });
    }

    fn scanned(&mut self, target: editor::Target, r: Result<Scan, printer::Error>, c: &Ctx) {
        let purpose = target.purpose;
        self.scanning = None;
        let scan = match r {
            Ok(s) => s,
            Err(printer::Error::Cancelled) => {
                self.print.card = None;
                return;
            }
            Err(e) => {
                config::log(&format!("scan: {e}"));
                self.print.card = None;
                self.refresh(c);
                return self.fail(i18n::printer_error(&e));
            }
        };
        match purpose {
            Purpose::Copy => self.start_print(print::Source::Images(vec![scan.jpeg]), c),
            Purpose::CardFront => {
                self.print.card = Some(scan.jpeg);
                self.dialog = Some(Dialog::TurnCard);
            }
            Purpose::CardBack => {
                if let Some(front) = self.print.card.take() {
                    self.start_print(print::Source::Card(front, scan.jpeg), c);
                }
            }
            Purpose::NewPage | Purpose::Replace => {
                self.unsaved = Some((target, scan));
                self.keep_scan(c);
            }
        }
    }

    /// Moves a scan into the session. If that fails, the scan stays in memory and the user can try again.
    fn keep_scan(&mut self, c: &Ctx) {
        let Some((mut target, scan)) = self.unsaved.take() else {
            return;
        };
        let r = (|| {
            if target.analysis.is_none() {
                target.analyse(&scan.jpeg)?;
            }
            self.invalidate_print();
            if self.editor.is_none() && target.session.is_none() {
                let store = self.store.clone().ok_or(document::Error::NoAccess)?;
                let session = store.create("")?;
                target.session = Some(session.id());
                self.editor = Some(Editor::new(session, store));
            }
            let e = self.editor.as_mut().ok_or(document::Error::NotFound)?;
            e.add(&scan, &target, self.tab == Tab::Scan && self.export.is_none(), c)
        })();
        match r {
            Ok(()) => self.notice = None,
            Err(e) => {
                config::log(&format!("saving a page: {e}"));
                self.unsaved = Some((target, scan));
                self.say(InfoBarSeverity::Error, i18n::document_error(&e), Some(Action::KeepScan));
            }
        }
    }

    fn dialog_closed(&mut self, r: ContentDialogResult, c: &Ctx) {
        let yes = r == ContentDialogResult::Primary;
        match self.dialog.take() {
            Some(Dialog::DeleteSession(id, _)) if yes => {
                if self.editor.as_ref().is_some_and(|e| e.session.id() == id) && !self.close_session() {
                    return;
                }
                if let Some(Err(e)) = self.store.as_ref().map(|s| s.delete(&id)) {
                    self.fail(i18n::document_error(&e));
                }
                self.reload_sessions();
            }
            Some(Dialog::NozzleCheck) if yes && self.job.is_none() && self.scanning.is_none() => {
                self.nozzle = None;
                let cancel = CancelToken::new();
                self.job = Some(PrintJob::new(cancel.clone()));
                c.spawn_background(move |_| {
                    let r = machine::with_printer(&cancel, |p| printer::nozzle_check::print(p, &cancel));
                    match r {
                        Ok(_) => Msg::NozzleSent,
                        Err(e) => Msg::Printed(Err(i18n::printer_error(&e))),
                    }
                });
            }
            Some(Dialog::TurnCard) => {
                if yes {
                    self.scan(Purpose::CardBack, c);
                } else {
                    self.print.card = None;
                }
            }
            Some(Dialog::EnablePanel) if yes => {
                if shell::request_firewall_rule(true) {
                    self.settings.panel_button = true;
                    self.save_settings();
                } else {
                    self.fail(t("firewall-declined"))
                }
                self.inspect_rules(c);
            }
            Some(Dialog::Unpair) if yes => {
                self.settings.printer = None;
                self.condition = None;
                self.trouble = None;
                self.found = None;
                self.save_settings();
                self.tab = Tab::Home;
            }
            _ => {}
        }
    }
}

impl Component for Main {
    type Input = String;
    type Message = Msg;

    fn create(request: &String, c: &Ctx) -> Self {
        let settings = Settings::load();
        let mut m = Self {
            store: config::sessions().ok(),
            tab: Tab::Home,
            size: WindowSize {
                width: 1180.0,
                height: 780.0,
            },
            condition: None,
            trouble: None,
            checking: false,
            notice: None,
            dialog: None,
            searching: false,
            found: None,
            address: String::new(),
            sessions: Vec::new(),
            covers: sessions::Covers::default(),
            editor: None,
            export: None,
            scanning: None,
            unsaved: None,
            print: print::Form::default(),
            job: None,
            nozzle: None,
            rules: (0, None),
            update: Search::Idle,
            offer: updates::State::load().offer().map(str::to_owned),
            text_languages: document::recognition::languages(),
            settings,
        };
        let requests = c.completion();
        std::thread::spawn(move || {
            let s = Signal::new("Open");
            loop {
                s.wait();
                if !requests.clone().complete(Msg::Request(shell::take_request())) {
                    return;
                }
            }
        });
        // Jobs of a window that crashed would block the scanner for others
        std::thread::spawn(|| machine::close_forgotten_jobs(false));
        m.go(Tab::Home, c);
        match updates::finished() {
            Some(session) if request.is_empty() => m.request(&format!("session {session}"), c),
            _ => m.request(request, c),
        }
        if let Some(v) = m.offer.clone() {
            m.say(
                InfoBarSeverity::Informational,
                tf("update-available", &[("version", &v)]),
                Some(Action::Update),
            );
        }
        m.load_covers(c);
        m
    }

    fn update(&mut self, m: Msg, c: &Ctx) {
        self.handle(m, c);
        self.load_covers(c);
    }

    fn view(&self, _: &String, k: &mut ViewContext<Self>) -> View {
        k.window_visuals(
            WindowVisuals::new()
                .client_size(1180.0, 780.0)
                .backdrop(SystemBackdrop::Mica)
                .constraints(WindowConstraints {
                    min_width: Some(860.0),
                    min_height: Some(580.0),
                    ..WindowConstraints::default()
                }),
        );
        k.on_window_size(k.callback(Msg::Size));
        let content = match self.tab {
            Tab::Home => self.home(k),
            Tab::Scan => match (&self.editor, &self.export) {
                (Some(e), Some(f)) => self.export_page(e, f, k),
                (Some(e), None) => self.editor_page(e, k),
                _ => self.sessions_page(k),
            },
            Tab::Print => self.print_page(k),
            Tab::Device => self.device_page(k),
            Tab::Settings => self.settings_page(k),
        };
        let item = |(tab, tag, glyph): (Tab, &str, &str)| {
            NavigationViewItem::new()
                .tag(tag)
                .icon(Icon::font(glyph))
                .is_selected(self.tab == tab)
                .content(TextBlock::new().text(match tab {
                    Tab::Home => t("tab-start"),
                    Tab::Scan => t("tab-scan"),
                    Tab::Print => t("tab-print"),
                    Tab::Device => t("tab-device"),
                    Tab::Settings => t("tab-settings"),
                }))
        };
        let [home, scan, print, device, settings] = TABS;
        let wide = self.wide();
        let navigation = NavigationView::new()
            .pane_display_mode(if wide {
                NavigationViewPaneDisplayMode::Left
            } else {
                NavigationViewPaneDisplayMode::LeftCompact
            })
            .open_pane_length(240.0)
            .is_pane_open(wide)
            .is_pane_toggle_button_visible(false)
            .is_back_button_visible(NavigationViewBackButtonVisible::Collapsed)
            .is_settings_visible(false)
            .menu_items((item(home), item(scan), item(print), item(device)))
            .pane_footer(if wide && self.settings.printer.is_some() {
                dotted(
                    self.state_colour(),
                    one_line(self.state_text()).font_size(12.0).opacity(0.8),
                )
                .margin(Thickness::new(20.0, 0.0, 12.0, 8.0))
                .into()
            } else {
                View::from(Border::new())
            })
            .footer_menu_items((item(settings),))
            .on_selected_tag_changed(k.callback(|tag: Option<std::rc::Rc<str>>| {
                Msg::Tab(
                    TABS.iter()
                        .find(|x| Some(x.1) == tag.as_deref())
                        .map_or(Tab::Home, |x| x.0),
                )
            }))
            .content(
                Grid::new()
                    .rows([GridLength::Auto, GridLength::STAR])
                    .children((self.notice_bar(k), Border::new().content(content).grid_row(1))),
            );
        let view: View = window_frame(k, navigation);
        view.content_dialog(self.dialog_view(k))
    }
}

/// Title bar with our icon above the content
fn window_frame(k: &mut ViewContext<Main>, content: NavigationView) -> View {
    k.window_title("Me.Scan");
    Grid::new()
        .rows([GridLength::Auto, GridLength::STAR])
        .children((
            TitleBar::new().title("Me.Scan").icon(Icon::image_svg(art::logo())),
            Border::new().grid_row(1).content(content),
        ))
        .into()
}

impl Main {
    /// Navigation with labels. The editor needs the room itself.
    fn wide(&self) -> bool {
        self.size.width >= 1000.0 && (self.tab != Tab::Scan || self.editor.is_none())
    }

    fn page_width(&self) -> f64 {
        let navigation = if self.wide() { 240.0 } else { 48.0 };
        (self.size.width - navigation - 72.0).clamp(300.0, 1040.0)
    }

    fn notice_bar(&self, k: &ViewContext<Self>) -> View {
        let Some(n) = &self.notice else {
            return Border::new().into();
        };
        let mut parts: Vec<View> = vec![
            InfoBar::new()
                .is_open(true)
                .severity(n.severity)
                .message(&n.text)
                .on_closed(k.callback(|()| Msg::CloseNotice))
                .into(),
        ];
        if let Some(a) = &n.action {
            let label = match a {
                Action::Undo => t("undo"),
                Action::ShowFile(_) => t("show-in-folder"),
                Action::KeepScan => t("try-again"),
                Action::Update => t("install"),
            };
            parts.push(
                Button::new()
                    .content(label)
                    .on_click(k.callback(|()| Msg::NoticeAction))
                    .grid_column(1)
                    .into(),
            );
        }
        Grid::new()
            .columns([GridLength::STAR, GridLength::Auto])
            .column_spacing(8.0)
            .margin(Thickness::new(16.0, 8.0, 16.0, 0.0))
            .children(parts)
            .into()
    }

    fn dialog_view(&self, k: &ViewContext<Self>) -> ContentDialog {
        let (title, body, yes) = match &self.dialog {
            Some(Dialog::DeleteSession(_, name)) => {
                (t("delete-title"), tf("delete-text", &[("name", name)]), t("delete"))
            }
            Some(Dialog::NozzleCheck) => (t("nozzle-check"), t("nozzle-ask").to_owned(), t("print")),
            Some(Dialog::TurnCard) => (t("copy-card"), t("card-turn").to_owned(), t("scan")),
            Some(Dialog::EnablePanel) => (
                t("panel-button"),
                format!(
                    "{}\n{}\n{}",
                    t("panel-privacy"),
                    self.settings.target().display(),
                    t("firewall-text")
                ),
                t("allow"),
            ),
            Some(Dialog::Unpair) => (t("unpair"), t("unpair-text").to_owned(), t("unpair")),
            None => ("", String::new(), "OK"),
        };
        ContentDialog::new()
            .is_open(self.dialog.is_some())
            .title(title)
            .content(text(body))
            .primary_button_text(yes)
            .close_button_text(t("cancel"))
            .default_button(ContentDialogButton::Close)
            .on_closed(k.callback(Msg::Dialog))
    }

    fn picked(&mut self, what: Pick, path: PathBuf, c: &Ctx) {
        match what {
            Pick::Folder => {
                self.settings.folder = Some(path);
                self.save_settings();
            }
            Pick::Pdf => self.append_to(path, c),
            Pick::Printable => {
                self.print.source = Some(print::Source::File(path));
                self.print.password.clear();
                self.preview_sheet(c);
            }
        }
    }
}

#[cfg(test)]
mod review_checks;
