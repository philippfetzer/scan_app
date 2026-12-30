//! Everything the installer needs from Windows: running programs, start menu, list of installed apps.
use crate::{NAME, PROGRAM, REMOVER, wide};
use std::{
    fs::File,
    io::{Error, ErrorKind, Result},
    os::windows::{fs::OpenOptionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::Command,
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::*,
        Security::{EqualSid, GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser},
        Storage::FileSystem::{DELETE, FILE_FLAG_DELETE_ON_CLOSE},
        System::{
            Diagnostics::ToolHelp::*, Registry::*, RemoteDesktop::ProcessIdToSessionId,
            SystemInformation::GetSystemDirectoryW, Threading::*,
        },
        UI::WindowsAndMessaging::*,
    },
    core::BOOL,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// How long to wait for the processes of other users
const OTHERS: Duration = Duration::from_secs(5);
const APPS: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Me.Scan";

/// Asked from Windows. Environment variables can be changed without administrator rights.
fn known_folder(id: &windows::core::GUID) -> Result<PathBuf> {
    use windows::Win32::{System::Com::CoTaskMemFree, UI::Shell::SHGetKnownFolderPath};
    // SAFETY: the returned text belongs to us and is freed exactly once.
    unsafe {
        let p = SHGetKnownFolderPath(id, Default::default(), None).map_err(|e| Error::from_raw_os_error(e.code().0))?;
        let s = p.to_string();
        CoTaskMemFree(Some(p.as_ptr().cast()));
        s.map(PathBuf::from).map_err(Error::other)
    }
}

pub fn program_files() -> Result<PathBuf> {
    known_folder(&windows::Win32::UI::Shell::FOLDERID_ProgramFiles)
}

pub fn system_folder() -> PathBuf {
    let mut b = [0u16; 260];
    // SAFETY: the length belongs to the buffer.
    let n = unsafe { GetSystemDirectoryW(b.as_mut_ptr(), b.len() as u32) } as usize;
    match b.get(..n) {
        Some(path) if n > 0 => String::from_utf16_lossy(path).into(),
        _ => r"C:\Windows\System32".into(),
    }
}

/// Windows does not rename or delete the working folder of a program. The app starts the installer from the program folder,
/// and "Installed apps" may do the same with the remover.
pub fn step_out() {
    let _ = std::env::set_current_dir(system_folder());
}

/// One of the small programs of Windows, without a window
fn tool(name: &str) -> Command {
    let folder = system_folder();
    let mut c = Command::new(folder.join(name));
    c.env("PATH", &folder)
        .env("SystemRoot", folder.parent().unwrap_or(&folder))
        .current_dir(&folder)
        .creation_flags(CREATE_NO_WINDOW);
    c
}

pub fn compress_folder(folder: &Path) {
    // Only saves space, so a drive that cannot do it is no error
    let _ = tool("compact.exe")
        .raw_arg(format!("/c /a /i /f /q /exe:lzx \"/s:{}\"", folder.display()))
        .output();
}

/// Processes whose program lies in this folder, of all signed-in users
fn running(folder: &Path) -> Vec<u32> {
    let mut found = Vec::new();
    let own = std::process::id();
    let start = format!("{}\\", folder.display()).to_lowercase();
    // SAFETY: all handles are closed once, all sizes belong to their buffers.
    unsafe {
        let list = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if list == INVALID_HANDLE_VALUE {
            return found;
        }
        let mut e = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(list, &raw mut e);
        while more != 0 {
            let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, e.th32ProcessID);
            if !p.is_null() {
                let (mut path, mut n) = ([0u16; 1024], 1024);
                if QueryFullProcessImageNameW(p, 0, path.as_mut_ptr(), &raw mut n) != 0 {
                    let path = String::from_utf16_lossy(path.get(..n as usize).unwrap_or_default());
                    if path.to_lowercase().starts_with(&start) && e.th32ProcessID != own {
                        found.push(e.th32ProcessID);
                    }
                }
                CloseHandle(p);
            }
            more = Process32NextW(list, &raw mut e);
        }
        CloseHandle(list);
    }
    found
}

unsafe extern "system" fn ask_to_close(w: HWND, processes: LPARAM) -> BOOL {
    // SAFETY: `close` passes a list that lives longer than the enumeration.
    unsafe {
        let processes = &*(processes as *const Vec<u32>);
        let mut id = 0;
        GetWindowThreadProcessId(w, &raw mut id);
        if processes.contains(&id) {
            let mut class = [0u16; 32];
            let n = GetClassNameW(w, class.as_mut_ptr(), 32) as usize;
            let tray = String::from_utf16_lossy(class.get(..n).unwrap_or_default()) == "Me.Scan.Tray";
            if tray || IsWindowVisible(w) != 0 {
                PostMessageW(w, WM_CLOSE, 0, 0);
            }
        }
    }
    1
}

/// The session of a signed-in user. Windows of other sessions cannot be reached.
fn session(process: u32) -> u32 {
    let mut s = 0;
    // SAFETY: the result outlives the call.
    unsafe { ProcessIdToSessionId(process, &raw mut s) };
    s
}

/// Asks the app to close and waits. It is never killed, because it could be saving a scan.
///
/// `ErrorKind::ResourceBusy` means it is still working, `WouldBlock` that it runs for another signed-in user.
pub fn close(folder: &Path, patience: Duration) -> Result<()> {
    let start = Instant::now();
    let own = session(std::process::id());
    loop {
        let processes = running(folder);
        if processes.is_empty() {
            return Ok(());
        }
        if processes.iter().any(|p| session(*p) != own) {
            // Short tasks end by themselves. Until then nobody's app is closed in vain.
            if start.elapsed() >= patience.min(OTHERS) {
                return Err(Error::from(ErrorKind::WouldBlock));
            }
            std::thread::sleep(Duration::from_millis(500).min(patience));
            continue;
        }
        if start.elapsed() >= patience {
            return Err(Error::from(ErrorKind::ResourceBusy));
        }
        // SAFETY: the list outlives the call.
        unsafe { EnumWindows(Some(ask_to_close), (&raw const processes) as LPARAM) };
        std::thread::sleep(Duration::from_millis(500).min(patience));
    }
}

fn shortcut_path() -> Result<PathBuf> {
    Ok(known_folder(&windows::Win32::UI::Shell::FOLDERID_CommonPrograms)?.join("Me.Scan.lnk"))
}

/// Start menu entry and "Installed apps"
pub fn register(target: &Path, version: &str, size: u64) -> Result<()> {
    shortcut(&target.join(PROGRAM), &shortcut_path()?)?;
    let remover = format!("\"{}\"", target.join(REMOVER).display());
    let texts = [
        ("DisplayName", NAME.to_owned()),
        ("DisplayVersion", version.to_owned()),
        ("Publisher", NAME.to_owned()),
        ("DisplayIcon", target.join(PROGRAM).display().to_string()),
        ("InstallLocation", target.display().to_string()),
        ("UninstallString", remover.clone()),
        ("QuietUninstallString", format!("{remover} --quiet")),
        ("URLInfoAbout", "https://github.com/philippfetzer/scan_app".to_owned()),
    ];
    for (name, text) in texts {
        let text = wide(&text);
        set(name, REG_SZ, text.as_ptr().cast(), text.len() * 2)?;
    }
    for (name, n) in [
        ("NoModify", 1),
        ("NoRepair", 1),
        ("EstimatedSize", (size / 1024) as u32),
    ] {
        set(name, REG_DWORD, (&raw const n).cast(), 4)?;
    }
    Ok(())
}

fn set(name: &str, kind: u32, data: *const core::ffi::c_void, size: usize) -> Result<()> {
    // SAFETY: the callers state the size of their own data.
    let r = unsafe {
        RegSetKeyValueW(
            HKEY_LOCAL_MACHINE,
            wide(APPS).as_ptr(),
            wide(name).as_ptr(),
            kind,
            data,
            size as u32,
        )
    };
    if r == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(Error::from_raw_os_error(r as i32))
    }
}

/// Removes start menu entry, list entry, autostart and firewall rule.
pub fn unregister(target: &Path) {
    let _ = shortcut_path().and_then(std::fs::remove_file);
    let _ = tool("netsh.exe")
        .raw_arg(format!(
            "advfirewall firewall delete rule name=\"{NAME}\" program=\"{}\"",
            target.join(PROGRAM).display()
        ))
        .output();
    // SAFETY: the text ends with a zero.
    unsafe { RegDeleteTreeW(HKEY_LOCAL_MACHINE, wide(APPS).as_ptr()) };
    for key in autostarts(target) {
        // SAFETY: as above.
        unsafe { RegDeleteKeyValueW(HKEY_USERS, wide(&key).as_ptr(), wide(NAME).as_ptr()) };
    }
}

/// Keys that start this installation, of all users who are signed in. The administrator who confirms the removal
/// can be somebody else than the user of the app.
fn autostarts(target: &Path) -> Vec<String> {
    (0..)
        .map_while(|n| {
            let (mut name, mut size) = ([0u16; 256], 256);
            // SAFETY: the size belongs to the buffer.
            let r = unsafe {
                RegEnumKeyExW(
                    HKEY_USERS,
                    n,
                    name.as_mut_ptr(),
                    &raw mut size,
                    null(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            };
            (r == ERROR_SUCCESS).then(|| String::from_utf16_lossy(name.get(..size as usize).unwrap_or_default()))
        })
        .map(|user| format!(r"{user}\Software\Microsoft\Windows\CurrentVersion\Run"))
        .filter(|key| text_value(HKEY_USERS, key, NAME).is_some_and(|c| starts(&c, target)))
        .collect()
}

/// Whether a command line starts the program in this folder
fn starts(command: &str, target: &Path) -> bool {
    let program = format!("\"{}\"", target.join(PROGRAM).display()).to_lowercase();
    command.to_lowercase().starts_with(&program)
}

fn shortcut(program: &Path, link: &Path) -> Result<()> {
    use windows::{
        Win32::{System::Com::*, UI::Shell::*},
        core::{HSTRING, Interface},
    };
    let r = || -> windows::core::Result<()> {
        // SAFETY: COM is initialised for this thread, the texts outlive the calls.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            l.SetPath(&HSTRING::from(program))?;
            l.SetWorkingDirectory(&HSTRING::from(program.parent().unwrap_or(program)))?;
            l.cast::<IPersistFile>()?.Save(&HSTRING::from(link), true)
        }
    };
    r().map_err(|e| Error::from_raw_os_error(e.code().0))
}

/// Starts the app through the Explorer, so that it does not inherit the administrator rights.
pub fn start(target: &Path) {
    let explorer = system_folder().with_file_name("explorer.exe");
    let _ = Command::new(explorer).arg(target.join(PROGRAM)).spawn();
}

/// Whether the desktop belongs to the account of this program. If somebody else typed the administrator password for
/// the user, the app would start in the wrong account.
pub fn is_own_desktop() -> bool {
    // SAFETY: a missing desktop gives process 0, which cannot be opened.
    unsafe {
        let mut id = 0;
        GetWindowThreadProcessId(GetShellWindow(), &raw mut id);
        let (own, desktop) = (user(GetCurrentProcessId()), user(id));
        matches!((own, desktop), (Some(a), Some(b)) if EqualSid(
            (*a.as_ptr().cast::<TOKEN_USER>()).User.Sid,
            (*b.as_ptr().cast::<TOKEN_USER>()).User.Sid,
        ) != 0)
    }
}

/// `TOKEN_USER` of a process. It points into itself, so it must not move.
fn user(process: u32) -> Option<Box<[u64; 32]>> {
    let (mut buffer, mut size) = (Box::new([0u64; 32]), 0);
    // SAFETY: both handles are closed once, the size belongs to the buffer.
    unsafe {
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process);
        if p.is_null() {
            return None;
        }
        let mut token = null_mut();
        let mut ok = OpenProcessToken(p, TOKEN_QUERY, &raw mut token);
        CloseHandle(p);
        if ok != 0 {
            ok = GetTokenInformation(token, TokenUser, buffer.as_mut_ptr().cast(), 256, &raw mut size);
            CloseHandle(token);
        }
        (ok != 0).then_some(buffer)
    }
}

/// A running program cannot delete itself, so the command line does it as soon as this one has ended.
/// The folder only goes if nothing else is in it.
pub fn remove_folder_later(target: &Path) {
    let _ = tool("cmd.exe")
        .raw_arg(format!(
            "/d /c \"(for /l %i in (1,1,30) do @(if exist \"{0}\\{REMOVER}\" (del /f /q \"{0}\\{REMOVER}\" & \
             ping.exe -n 2 127.0.0.1))) >nul 2>&1 & rmdir \"{0}\" 2>nul\"",
            target.display()
        ))
        .spawn();
}

/// `None` if another installation is running. The claim lasts as long as the file.
///
/// The file lies beside the program folder, where only administrators can create it.
pub fn claim(target: &Path) -> Result<Option<File>> {
    const READ_AND_DELETE: u32 = GENERIC_READ | DELETE;
    let r = File::options()
        .create(true)
        .write(true)
        .access_mode(READ_AND_DELETE)
        .share_mode(0)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
        .open(target.with_file_name(format!("{NAME}.lock")));
    match r {
        Ok(f) => Ok(Some(f)),
        Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) => Ok(None),
        Err(e) => Err(e),
    }
}

/// The version in the list of installed apps
pub fn installed_version() -> Option<String> {
    text_value(HKEY_LOCAL_MACHINE, APPS, "DisplayVersion")
}

fn text_value(root: HKEY, key: &str, name: &str) -> Option<String> {
    let mut text = [0u16; 1024];
    let mut size = size_of_val(&text) as u32;
    // SAFETY: the size belongs to the buffer.
    let r = unsafe {
        RegGetValueW(
            root,
            wide(key).as_ptr(),
            wide(name).as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            text.as_mut_ptr().cast(),
            &raw mut size,
        )
    };
    let text = String::from_utf16_lossy(&text);
    (r == ERROR_SUCCESS).then(|| text.split('\0').next().unwrap_or_default().to_owned())
}

pub fn is_windows_11() -> bool {
    text_value(
        HKEY_LOCAL_MACHINE,
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
        "CurrentBuildNumber",
    )
    .is_none_or(|t| t.parse::<u32>().is_ok_and(|b| b >= 22000))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_our_own_autostart_is_removed() {
        let t = Path::new(r"C:\Program Files\Me.Scan");
        assert!(starts(r#""c:\program files\me.scan\MESCAN.exe" --tray"#, t));
        assert!(!starts(r#""C:\repos\target\debug\mescan.exe" --tray"#, t));
        assert!(!starts(r#""C:\Program Files\Other\mescan.exe""#, t));
        // Reads the keys of all signed-in users without changing them
        assert!(autostarts(Path::new(r"C:\no such folder")).is_empty());
    }

    #[test]
    fn accounts_and_sessions_are_told_apart() {
        assert!(user(std::process::id()).is_some() && user(0).is_none());
        assert_eq!(session(0), 0);
    }
}
