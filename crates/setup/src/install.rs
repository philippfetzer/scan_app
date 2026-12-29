//! Replaces the program folder in one step. The old version stays until the new one is complete.
use crate::{NAME, PROGRAM, windows_parts as system};
use std::{
    fs,
    io::{Error, ErrorKind, Result, Write},
    path::{Path, PathBuf},
    time::Duration,
};

fn beside(target: &Path, kind: &str) -> PathBuf {
    target.with_file_name(format!("{NAME}.{kind}"))
}

/// Repairs what a power failure during an earlier installation left behind.
fn tidy(target: &Path) -> Result<()> {
    let (stage, old) = (beside(target, "new"), beside(target, "old"));
    if old.exists() {
        if target.exists() {
            fs::remove_dir_all(&old)?;
        } else {
            fs::rename(&old, target)?;
        }
    }
    if stage.exists() {
        fs::remove_dir_all(&stage)?;
    }
    Ok(())
}

/// Never touches a folder that is not ours.
fn ours(target: &Path) -> Result<bool> {
    match fs::symlink_metadata(target) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
        Ok(m) if m.is_dir() && target.join(PROGRAM).is_file() => Ok(true),
        Ok(_) => Err(Error::new(ErrorKind::AlreadyExists, "unexpected folder")),
    }
}

/// Puts the files in place. `ErrorKind::ResourceBusy` means the app is still working.
pub fn install(target: &Path, files: &[(String, Vec<u8>)], patience: Duration) -> Result<()> {
    tidy(target)?;
    let (stage, old) = (beside(target, "new"), beside(target, "old"));
    let update = ours(target)?;
    let r = (|| {
        for (name, d) in files {
            let path = stage.join(name);
            if let Some(folder) = path.parent() {
                fs::create_dir_all(folder)?;
            }
            let mut f = fs::File::create_new(&path)?;
            f.write_all(d)?;
            f.sync_all()?;
        }
        // Windows unpacks these files while loading them, the app takes a third of the space
        system::compress_folder(&stage);
        if update {
            system::close(target, patience)?;
            retry(|| fs::rename(target, &old))?;
        }
        if let Err(e) = retry(|| fs::rename(&stage, target)) {
            if update {
                retry(|| fs::rename(&old, target))?;
            }
            return Err(e);
        }
        Ok(())
    })();
    let _ = fs::remove_dir_all(&stage);
    r?;
    // Whatever stays because it is in use disappears with the next installation
    let _ = fs::remove_dir_all(&old);
    Ok(())
}

/// Removes everything except `keep`, the running program itself.
pub fn remove(target: &Path, keep: Option<&Path>, patience: Duration) -> Result<()> {
    if !ours(target)? {
        return Ok(());
    }
    system::close(target, patience)?;
    // The program goes last, it marks the folder as ours
    let mut rest = Vec::new();
    for e in fs::read_dir(target)? {
        let path = e?.path();
        if Some(path.as_path()) == keep {
            continue;
        }
        if path.file_name().is_some_and(|n| n.eq_ignore_ascii_case(PROGRAM)) {
            rest.push(path);
        } else if path.is_dir() {
            retry(|| fs::remove_dir_all(&path))?;
        } else {
            retry(|| fs::remove_file(&path))?;
        }
    }
    for path in rest {
        retry(|| fs::remove_file(&path))?;
    }
    if keep.is_none() {
        retry(|| fs::remove_dir(target))?;
    }
    Ok(())
}

/// Virus scanners hold new files open for a moment.
fn retry<T>(mut f: impl FnMut() -> Result<T>) -> Result<T> {
    for _ in 0..20 {
        match f() {
            Err(e) if matches!(e.raw_os_error(), Some(5 | 32 | 33)) => std::thread::sleep(Duration::from_millis(250)),
            r => return r,
        }
    }
    f()
}
