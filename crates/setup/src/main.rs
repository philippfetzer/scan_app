//! Installer and remover of Me.Scan. With content it installs, the copy without content removes.
#![windows_subsystem = "windows"]
mod dialog;

use setup::{PROGRAM, REMOVER, archive, install, is_older, texts, windows_parts as system};
use std::{
    io::{Error, ErrorKind, Result},
    path::Path,
    process::exit,
    time::Duration,
};
use windows_sys::Win32::System::LibraryLoader::*;

const PATIENCE: Duration = Duration::from_secs(60);
const VERSION: &str = env!("CARGO_PKG_VERSION");

fn content() -> Option<&'static [u8]> {
    // SAFETY: a resource stays in memory as long as the program runs.
    unsafe {
        let r = FindResourceW(std::ptr::null_mut(), setup::wide("CONTENT").as_ptr(), 10 as _);
        if r.is_null() {
            return None;
        }
        let d = LockResource(LoadResource(std::ptr::null_mut(), r));
        (!d.is_null()).then(|| std::slice::from_raw_parts(d.cast(), SizeofResource(std::ptr::null_mut(), r) as usize))
    }
}

fn run_install(d: &[u8], target: &Path) -> Result<()> {
    let files = archive::unpack(d)?;
    install::install(target, &files, PATIENCE)?;
    // The compressed files take about a third
    let size = files.iter().map(|f| f.1.len() as u64).sum::<u64>() / 3;
    system::register(target, VERSION, size)
}

/// Whether this program lies in the folder it is about to remove
fn is_inside(target: &Path) -> bool {
    let own = std::env::current_exe().and_then(|p| p.parent().unwrap_or(&p).canonicalize());
    matches!((own, target.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

fn text_for(e: &Error) -> &'static str {
    match e.kind() {
        ErrorKind::ResourceBusy => "busy",
        ErrorKind::WouldBlock => "other-user",
        ErrorKind::AlreadyExists if e.raw_os_error().is_none() => "foreign",
        ErrorKind::StorageFull => "disk-full",
        ErrorKind::InvalidData => "damaged",
        _ => "failed",
    }
}

fn main() {
    // SAFETY: only restricts where libraries are loaded from.
    unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) };
    let mode = std::env::args().nth(1).unwrap_or_default();
    let (quiet, update) = (mode == "--quiet", mode == "--update");
    let mut texts = texts::Texts::load();
    let fail = |texts: &texts::Texts, key: &str| -> ! {
        if !quiet {
            dialog::error(texts, key);
        }
        exit(1)
    };
    if !system::is_windows_11() {
        fail(&texts, "needs-windows-11");
    }
    let Ok(target) = system::program_files().map(|p| p.join(setup::NAME)) else {
        fail(&texts, "failed")
    };
    // Stays open until the end
    let _claim = match system::claim(&target) {
        Ok(Some(file)) => file,
        Ok(None) => fail(&texts, "running"),
        Err(e) => fail(&texts, text_for(&e)),
    };
    let content = content();
    let is_remover = |p: &Path| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case(REMOVER));
    if content.is_none() && std::env::current_exe().is_ok_and(|p| !is_remover(&p)) {
        fail(&texts, "damaged");
    }
    let action = if content.is_some() { "install" } else { "remove" };
    let mut question = action;
    if content.is_some()
        && target.join(PROGRAM).is_file()
        && let Some(installed) = system::installed_version().filter(|v| is_older(VERSION, v))
    {
        texts.set("{installed}", installed);
        if quiet || update {
            fail(&texts, "older");
        }
        question = "downgrade";
    }
    if !quiet && !update && !dialog::ask(&texts, question) {
        return;
    }
    let inside = content.is_none() && is_inside(&target);
    let folder = target.clone();
    let work = move || match content {
        Some(d) => run_install(d, &folder),
        None => {
            install::remove(&folder, inside, PATIENCE)?;
            system::unregister(&folder);
            Ok(())
        }
    };
    let result = if quiet {
        work()
    } else {
        dialog::working(&texts, action, work)
    };
    match result {
        Ok(()) if content.is_none() => {
            if !quiet {
                dialog::done(&texts, "removed");
            }
            // Only now, because this program has to end soon for it
            if inside {
                system::remove_folder_later(&target);
            }
        }
        Ok(()) if quiet => {}
        Ok(()) if system::is_own_desktop() => system::start(&target),
        Ok(()) => dialog::done(&texts, "installed"),
        Err(e) => {
            // The old version goes on as if nothing had happened
            if update && system::is_own_desktop() {
                system::start(&target);
            }
            if e.kind() == ErrorKind::AlreadyExists {
                texts.set("{folder}", e.to_string());
            }
            fail(&texts, text_for(&e))
        }
    }
}
