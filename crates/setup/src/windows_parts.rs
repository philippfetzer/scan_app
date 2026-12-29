//! Everything the installer needs from Windows: running programs, start menu, list of installed apps.
use crate::{NAME, PROGRAM, REMOVER, wide};
use std::{
    io::{Error, ErrorKind, Result},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::*,
        System::{Diagnostics::ToolHelp::*, Registry::*, Threading::*},
        UI::WindowsAndMessaging::*,
    },
    core::BOOL,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const APPS: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Me.Scan";

pub fn system_folder() -> PathBuf {
    std::env::var_os("SystemRoot")
        .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from)
        .join("System32")
}

pub fn compress_folder(folder: &Path) {
    // Only saves space, so a drive that cannot do it is no error
    let _ = Command::new(system_folder().join("compact.exe"))
        .raw_arg(format!("/c /a /i /f /q /exe:lzx \"/s:{}\"", folder.display()))
        .creation_flags(CREATE_NO_WINDOW)
        .output();
}

/// Processes whose program lies in this folder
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

/// Asks the app to close and waits. It is never killed, because it could be saving a scan.
pub fn close(folder: &Path, patience: Duration) -> Result<()> {
    let end = Instant::now() + patience;
    loop {
        let processes = running(folder);
        if processes.is_empty() {
            return Ok(());
        }
        if Instant::now() >= end {
            return Err(Error::from(ErrorKind::ResourceBusy));
        }
        // SAFETY: the list outlives the call.
        unsafe { EnumWindows(Some(ask_to_close), (&raw const processes) as LPARAM) };
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn shortcut_path() -> PathBuf {
    std::env::var_os("ProgramData")
        .map_or_else(|| PathBuf::from(r"C:\ProgramData"), PathBuf::from)
        .join(r"Microsoft\Windows\Start Menu\Programs\Me.Scan.lnk")
}

/// Start menu entry and "Installed apps"
pub fn register(target: &Path, version: &str, size: u64) -> Result<()> {
    shortcut(&target.join(PROGRAM), &shortcut_path())?;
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
    let _ = std::fs::remove_file(shortcut_path());
    let _ = Command::new(system_folder().join("netsh.exe"))
        .raw_arg(format!(
            "advfirewall firewall delete rule name=\"{NAME}\" program=\"{}\"",
            target.join(PROGRAM).display()
        ))
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    // SAFETY: the texts end with a zero.
    unsafe {
        RegDeleteTreeW(HKEY_LOCAL_MACHINE, wide(APPS).as_ptr());
        RegDeleteKeyValueW(
            HKEY_CURRENT_USER,
            wide(r"Software\Microsoft\Windows\CurrentVersion\Run").as_ptr(),
            wide(NAME).as_ptr(),
        );
    }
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

/// A running program cannot delete itself, so the command line does it a moment later.
pub fn remove_folder_later(target: &Path) {
    let _ = Command::new(system_folder().join("cmd.exe"))
        .raw_arg(format!(
            "/d /c \"for /l %i in (1,1,30) do @(if exist \"{0}\" (rmdir /s /q \"{0}\" & ping -n 2 127.0.0.1 >nul))\"",
            target.display()
        ))
        .current_dir(system_folder())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}

/// `false` if another installation is running. Keeps the claim until the process ends.
pub fn claim() -> bool {
    // SAFETY: the name ends with a zero. The handle is kept on purpose.
    unsafe {
        let h = CreateMutexW(null(), 0, wide(r"Global\Me.Scan.Setup").as_ptr());
        !h.is_null() && GetLastError() != ERROR_ALREADY_EXISTS
    }
}

pub fn is_windows_11() -> bool {
    let (mut text, mut size) = ([0u16; 16], 32u32);
    // SAFETY: the size belongs to the buffer.
    let r = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            wide(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion").as_ptr(),
            wide("CurrentBuildNumber").as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            text.as_mut_ptr().cast(),
            &raw mut size,
        )
    };
    let text = String::from_utf16_lossy(&text);
    r != ERROR_SUCCESS || text.trim_end_matches('\0').parse::<u32>().is_ok_and(|b| b >= 22000)
}
