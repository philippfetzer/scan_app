//! Connections to Windows: dialogs, starting programs, autostart, firewall, single instance.
use crate::config;
use std::{
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
    ptr::{null, null_mut},
};
use windows::{
    Win32::{
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
            CoUninitialize,
        },
        UI::Shell::{Common::COMDLG_FILTERSPEC, *},
    },
    core::{HSTRING, PCWSTR},
};
use windows_sys::Win32::{
    Foundation::*,
    System::{Registry::*, SystemInformation::GetSystemDirectoryW, Threading::*},
    UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW, ShellExecuteW},
    UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow, SW_SHOWNORMAL},
};

/// Ends the program at once. A normal end lets Windows unload its libraries first, and its part for drawing PDF pages often
/// crashes then. Everything we have is on the disk already.
pub fn leave(code: i32) -> ! {
    // SAFETY: ends this process only.
    unsafe { TerminateProcess(GetCurrentProcess(), code as u32) };
    std::process::exit(code)
}

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
pub const PUSH_PORT: u16 = printer::push_scan::PORT;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub fn documents() -> PathBuf {
    // SAFETY: the returned text belongs to us and is freed exactly once.
    unsafe {
        SHGetKnownFolderPath(&FOLDERID_Documents, Default::default(), None)
            .ok()
            .and_then(|p| {
                let s = p.to_string().ok().map(PathBuf::from);
                CoTaskMemFree(Some(p.as_ptr().cast()));
                s
            })
            .unwrap_or_else(|| std::env::var_os("USERPROFILE").map_or_else(std::env::temp_dir, PathBuf::from))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    Folder,
    Pdf,
    Printable,
}

/// Opens the Windows dialog on its own thread. `None` if the user cancels.
pub fn pick(owner: isize, what: Pick) -> Option<PathBuf> {
    std::thread::spawn(move || {
        // SAFETY: COM is initialised for this thread only and released at the end. All pointers outlive their calls.
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().ok()?;
            let r = (|| -> windows::core::Result<PathBuf> {
                let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
                let mut o = d.GetOptions()? | FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR;
                let names = [HSTRING::from("PDF"), HSTRING::from("PDF, JPEG, PNG, TIFF")];
                let patterns = [
                    HSTRING::from("*.pdf"),
                    HSTRING::from("*.pdf;*.jpg;*.jpeg;*.png;*.tif;*.tiff"),
                ];
                let n = usize::from(what == Pick::Printable);
                let filter = [COMDLG_FILTERSPEC {
                    pszName: PCWSTR(names[n].as_ptr()),
                    pszSpec: PCWSTR(patterns[n].as_ptr()),
                }];
                if what == Pick::Folder {
                    o |= FOS_PICKFOLDERS;
                } else {
                    d.SetFileTypes(&filter)?;
                }
                d.SetOptions(o)?;
                d.Show(Some(windows::Win32::Foundation::HWND(owner as *mut _)))?;
                let p = d.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
                let s = PathBuf::from(p.to_string().unwrap_or_default());
                CoTaskMemFree(Some(p.as_ptr().cast()));
                Ok(s)
            })();
            CoUninitialize();
            r.ok()
        }
    })
    .join()
    .ok()
    .flatten()
}

pub fn open(path: &Path) {
    let p = wide(&path.to_string_lossy());
    // SAFETY: the texts end with a zero and outlive the call.
    unsafe {
        ShellExecuteW(
            null_mut(),
            wide("open").as_ptr(),
            p.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
}

pub fn show_in_folder(path: &Path) {
    // File names never contain quotes on Windows
    let _ = Command::new(system_folder().with_file_name("explorer.exe"))
        .raw_arg(format!("/select,\"{}\"", path.display()))
        .spawn();
}

pub fn start(args: &[&str]) {
    if let Ok(exe) = std::env::current_exe() {
        let _ = Command::new(exe).args(args).spawn();
    }
}

/// Runs one of our own short tasks without a window and returns its one line.
pub fn run_task(args: &[&str]) -> Option<String> {
    let out = Command::new(std::env::current_exe().ok()?)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    Some(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

pub fn is_running(id: u32) -> bool {
    // SAFETY: the handle is closed again.
    unsafe {
        let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, id);
        if h.is_null() {
            return false;
        }
        let r = WaitForSingleObject(h, 0) == WAIT_TIMEOUT;
        CloseHandle(h);
        r
    }
}

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_NAME: &str = "Me.Scan";
/// What the user has set for the same entry in Task Manager or in the Windows settings
const APPROVED_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

pub fn autostart() -> bool {
    let (mut size, mut choice, mut length) = (0u32, [0u8; 12], 12u32);
    // SAFETY: only asks whether the first value exists. The buffer for the second is as long as stated.
    unsafe {
        let there = RegGetValueW(
            HKEY_CURRENT_USER,
            wide(RUN_KEY).as_ptr(),
            wide(RUN_NAME).as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            null_mut(),
            &raw mut size,
        ) == ERROR_SUCCESS;
        let chosen = RegGetValueW(
            HKEY_CURRENT_USER,
            wide(APPROVED_KEY).as_ptr(),
            wide(RUN_NAME).as_ptr(),
            RRF_RT_REG_BINARY,
            null_mut(),
            choice.as_mut_ptr().cast(),
            &raw mut length,
        ) == ERROR_SUCCESS;
        there && !(chosen && switched_off(choice))
    }
}

/// Windows writes an odd number at the start for entries that the user has switched off.
fn switched_off(choice: [u8; 12]) -> bool {
    choice[0] & 1 == 1
}

pub fn set_autostart(on: bool) {
    let Ok(exe) = std::env::current_exe() else { return };
    let command = wide(&format!("\"{}\" --tray", exe.display()));
    // SAFETY: all texts end with a zero, the length includes it.
    unsafe {
        if on {
            // Otherwise an entry that was switched off in Task Manager would stay off
            RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(APPROVED_KEY).as_ptr(), wide(RUN_NAME).as_ptr());
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                wide(RUN_KEY).as_ptr(),
                wide(RUN_NAME).as_ptr(),
                REG_SZ,
                command.as_ptr().cast(),
                (command.len() * 2) as u32,
            );
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(RUN_KEY).as_ptr(), wide(RUN_NAME).as_ptr());
        }
    }
}

/// Asks for administrator rights and starts a program. `None` if the user declines.
fn elevated(program: &Path, args: &str) -> Option<HANDLE> {
    let (program, verb, args) = (wide(&program.to_string_lossy()), wide("runas"), wide(args));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: verb.as_ptr(),
        lpFile: program.as_ptr(),
        lpParameters: args.as_ptr(),
        nShow: SW_SHOWNORMAL,
        ..Default::default()
    };
    // SAFETY: the texts end with a zero and outlive the call.
    let ok = unsafe { ShellExecuteExW(&mut info) };
    (ok != 0 && !info.hProcess.is_null()).then_some(info.hProcess)
}

/// Waits for the end of the program. `false` if the user declines or the program fails.
pub fn run_as_administrator(program: &Path, args: &str) -> bool {
    let Some(h) = elevated(program, args) else {
        return false;
    };
    let mut code = 1;
    // SAFETY: the handle is closed once.
    unsafe {
        WaitForSingleObject(h, INFINITE);
        GetExitCodeProcess(h, &mut code);
        CloseHandle(h);
    }
    code == 0
}

/// Asks for administrator rights and sets up the firewall rule. Returns whether the rule is in place.
pub fn request_firewall_rule(enable: bool) -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let Some(h) = elevated(&exe, if enable { "--firewall" } else { "--firewall-off" }) else {
        return false;
    };
    let mut code = 1;
    // SAFETY: the handle is closed once.
    unsafe {
        if WaitForSingleObject(h, 15_000) == WAIT_OBJECT_0 {
            GetExitCodeProcess(h, &mut code);
        }
        CloseHandle(h);
    }
    code == 0
}

/// Inspect the rules for this executable, independently of the stored preference.
/// A missing, extra or broader rule must never be shown as the expected private pair.
pub fn firewall_rules() -> Option<bool> {
    let script = r#"
$ErrorActionPreference = 'Stop'
$rules = @((New-Object -ComObject HNetCfg.FwPolicy2).Rules | Where-Object {
    $_.Name -eq 'Me.Scan' -and $_.ApplicationName -eq $env:MESCAN_RULE_APP
})
if (!$rules.Count) { exit 0 }
if ($rules.Count -ne 2) { exit 2 }
foreach ($protocol in 6,17) {
    $match = @($rules | Where-Object {
        $_.Protocol -eq $protocol -and $_.Enabled -and $_.Direction -eq 1 -and
        $_.Action -eq 1 -and $_.Profiles -eq 2 -and $_.LocalPorts -eq $env:MESCAN_RULE_PORT -and
        $_.RemoteAddresses -eq 'LocalSubnet'
    })
    if ($match.Count -ne 1) { exit 2 }
}
exit 10
"#;
    let code = Command::new(system_folder().join(r"WindowsPowerShell\v1.0\powershell.exe"))
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("MESCAN_RULE_APP", std::env::current_exe().ok()?)
        .env("MESCAN_RULE_PORT", PUSH_PORT.to_string())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?
        .status
        .code()?;
    match code {
        0 => Some(false),
        10 => Some(true),
        _ => None,
    }
}

/// Only this program, only port 2968, only devices in the same network. Needs administrator rights.
pub fn configure_firewall(enable: bool) -> i32 {
    let Ok(exe) = std::env::current_exe() else { return 1 };
    let netsh = |args: &str| {
        let folder = system_folder();
        Command::new(folder.join("netsh.exe"))
            .raw_arg(format!("advfirewall firewall {args}"))
            .env("PATH", &folder)
            .env("SystemRoot", folder.parent().unwrap_or(&folder))
            .current_dir(&folder)
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .is_ok_and(|s| s.success())
    };
    let remove = || netsh(&format!("delete rule name=\"Me.Scan\" program=\"{}\"", exe.display()));
    if !enable {
        return i32::from(!remove());
    }
    remove();
    let ok = ["TCP", "UDP"].iter().all(|p| {
        netsh(&format!(
            "add rule name=\"Me.Scan\" dir=in action=allow program=\"{}\" protocol={p} localport={PUSH_PORT} remoteip=localsubnet profile=private",
            exe.display()
        ))
    });
    if !ok {
        remove();
    }
    i32::from(!ok)
}

/// Asked from Windows. Environment variables can be changed without administrator rights.
pub fn system_folder() -> PathBuf {
    let mut b = [0u16; 260];
    // SAFETY: the length belongs to the buffer.
    let n = unsafe { GetSystemDirectoryW(b.as_mut_ptr(), b.len() as u32) } as usize;
    match b.get(..n) {
        Some(path) if n > 0 => String::from_utf16_lossy(path).into(),
        _ => r"C:\Windows\System32".into(),
    }
}

/// A signal between our own processes of this Windows session
pub struct Signal(HANDLE);

// SAFETY: event handles may be used from any thread.
unsafe impl Send for Signal {}
unsafe impl Sync for Signal {}

impl Signal {
    pub fn new(name: &str) -> Self {
        // Test runs with their own data folder must not talk to the installed app
        let suffix = if std::env::var_os("MESCAN_DATA").is_some() {
            ".Test"
        } else {
            ""
        };
        let n = wide(&format!(r"Local\Me.Scan.{name}{suffix}"));
        // SAFETY: the name ends with a zero.
        Self(unsafe { CreateEventW(null(), 0, 0, n.as_ptr()) })
    }
    pub fn set(&self) {
        // SAFETY: the handle stays open as long as `self`.
        unsafe { SetEvent(self.0) };
    }
    pub fn wait(&self) {
        // SAFETY: as above.
        unsafe { WaitForSingleObject(self.0, INFINITE) };
    }
}

impl Drop for Signal {
    fn drop(&mut self) {
        // SAFETY: closed exactly once.
        unsafe { CloseHandle(self.0) };
    }
}

/// `false` if another process of this kind is already running. Keeps the claim until the process ends.
pub fn claim(name: &str) -> bool {
    let suffix = if std::env::var_os("MESCAN_DATA").is_some() {
        ".Test"
    } else {
        ""
    };
    let n = wide(&format!(r"Local\Me.Scan.{name}.Running{suffix}"));
    // SAFETY: the name ends with a zero. The handle is kept on purpose.
    unsafe {
        let h = CreateMutexW(null(), 0, n.as_ptr());
        !h.is_null() && GetLastError() != ERROR_ALREADY_EXISTS
    }
}

/// Lets the window that is already open come to the front. Windows allows that only to the process the user has just
/// started, which is this one.
pub fn allow_front() {
    // SAFETY: only passes on our own right.
    unsafe { AllowSetForegroundWindow(ASFW_ANY) };
}

/// Hands a request to the window that is already open.
pub fn send_request(what: &str) {
    if document::files::replace(&config::data_folder().join("request.txt"), what.as_bytes()).is_ok() {
        Signal::new("Open").set();
    }
}

pub fn take_request() -> String {
    let p = config::data_folder().join("request.txt");
    let s = std::fs::read_to_string(&p).unwrap_or_default();
    let _ = std::fs::remove_file(p);
    s
}

/// Tells the tray process that settings have changed.
pub fn settings_changed() {
    Signal::new("Settings").set();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn autostart_respects_task_manager() {
        let entry = |first| {
            let mut e = [0u8; 12];
            e[0] = first;
            e
        };
        assert!(!switched_off(entry(2)) && !switched_off(entry(6)));
        assert!(switched_off(entry(3)) && switched_off(entry(7)));
    }

    /// Runs again as a process of its own whose environment points to another place.
    #[test]
    fn environment_variables_do_not_move_the_system_folder() {
        if let Ok(expected) = std::env::var("MESCAN_EXPECTED_FOLDER") {
            assert_eq!(system_folder(), PathBuf::from(expected));
            return;
        }
        let ok = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "shell::tests::environment_variables_do_not_move_the_system_folder",
            ])
            .env("MESCAN_EXPECTED_FOLDER", system_folder())
            .env("SystemRoot", r"C:\elsewhere")
            .output()
            .unwrap();
        assert!(ok.status.success() && String::from_utf8_lossy(&ok.stdout).contains("1 passed"));
    }
}
