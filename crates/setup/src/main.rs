//! Installer and remover of Me.Scan. With content it installs, the copy without content removes.
#![windows_subsystem = "windows"]
mod dialog;

use setup::{REMOVER, archive, install, texts, windows_parts as system};
use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
    time::Duration,
};
use windows_sys::Win32::System::LibraryLoader::*;

const PATIENCE: Duration = Duration::from_secs(60);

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

fn target() -> PathBuf {
    std::env::var_os("ProgramW6432")
        .or_else(|| std::env::var_os("ProgramFiles"))
        .map_or_else(|| PathBuf::from(r"C:\Program Files"), PathBuf::from)
        .join(setup::NAME)
}

fn run_install(d: &[u8], target: &Path) -> std::io::Result<()> {
    let files = archive::unpack(d)?;
    install::install(target, &files, PATIENCE)?;
    // The compressed files take about a third
    let size = files.iter().map(|f| f.1.len() as u64).sum::<u64>() / 3;
    system::register(target, env!("CARGO_PKG_VERSION"), size)
}

fn run_remove(target: &Path) -> std::io::Result<()> {
    let own = std::env::current_exe().ok().filter(|p| p.parent() == Some(target));
    install::remove(target, own.as_deref(), PATIENCE)?;
    system::unregister(target);
    if own.is_some() {
        system::remove_folder_later(target);
    }
    Ok(())
}

fn main() {
    // SAFETY: only restricts where libraries are loaded from.
    unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) };
    let mode = std::env::args().nth(1).unwrap_or_default();
    let (quiet, update) = (mode == "--quiet", mode == "--update");
    let texts = texts::Texts::load();
    let fail = |key: &str| -> ! {
        if !quiet {
            dialog::error(&texts, key);
        }
        std::process::exit(1)
    };
    if !system::is_windows_11() {
        fail("needs-windows-11");
    }
    if !system::claim() {
        std::process::exit(1);
    }
    let (content, target) = (content(), target());
    if content.is_none() && std::env::current_exe().is_ok_and(|p| !p.ends_with(REMOVER)) {
        fail("damaged");
    }
    let action = if content.is_some() { "install" } else { "remove" };
    if !quiet && !update && !dialog::ask(&texts, action) {
        return;
    }
    let folder = target.clone();
    let work = move || match content {
        Some(d) => run_install(d, &folder),
        None => run_remove(&folder),
    };
    let result = if quiet {
        work()
    } else {
        dialog::working(&texts, action, work)
    };
    match result {
        Ok(()) if quiet => {}
        Ok(()) if content.is_some() => system::start(&target),
        Ok(()) => dialog::done(&texts),
        Err(e) => {
            // The old version goes on as if nothing had happened
            if update {
                system::start(&target);
            }
            fail(match e.kind() {
                ErrorKind::ResourceBusy => "busy",
                ErrorKind::StorageFull => "disk-full",
                ErrorKind::InvalidData => "damaged",
                _ => "failed",
            })
        }
    }
}
