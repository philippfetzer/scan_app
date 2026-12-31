//! Replaces the program folder in one step. The old version stays until the new one is complete.
//!
//! Every folder of ours contains a list of the files in it. Only these are ever deleted, everything else stays.
use crate::{NAME, PROGRAM, REMOVER, archive, windows_parts as system};
use std::{
    collections::BTreeSet,
    fs,
    io::{Error, ErrorKind, Result, Write},
    path::{Path, PathBuf},
    time::Duration,
};

/// Written first and deleted last, so half a folder can be recognised as well
pub const LIST: &str = "installed.txt";
/// 1.0.0 did not write a list
const FIRST_RELEASE: &str = include_str!("names-1.0.0.txt");

/// All names in lower case, relative to the folder
type Names = BTreeSet<String>;

#[derive(PartialEq, Eq)]
enum Found {
    Nothing,
    /// Some of our files without a program: an interrupted removal
    Rest,
    Version,
}

fn beside(target: &Path, kind: &str) -> PathBuf {
    target.with_file_name(format!("{NAME}.{kind}"))
}

fn listed(folder: &Path) -> Option<Names> {
    let text = fs::read_to_string(folder.join(LIST)).ok()?;
    Some(names(text.lines().filter(|n| archive::is_plain(n))))
}

fn names<'a>(all: impl Iterator<Item = &'a str>) -> Names {
    all.map(str::to_lowercase).collect()
}

/// Everything in this folder that can come from us
fn known(folder: &Path) -> Names {
    let mut n = names(FIRST_RELEASE.lines().chain([LIST]));
    n.extend(listed(folder).unwrap_or_default());
    n
}

#[derive(Default)]
struct Content {
    ours: Vec<PathBuf>,
    /// Our subfolders, the innermost first
    folders: Vec<PathBuf>,
    foreign: Vec<PathBuf>,
}

/// Never looks behind links.
fn sort(root: &Path, folder: &str, known: &Names, c: &mut Content) -> Result<()> {
    for e in fs::read_dir(root.join(folder))? {
        let e = e?;
        let name = e.file_name().to_string_lossy().into_owned();
        let name = if folder.is_empty() {
            name
        } else {
            format!("{folder}\\{name}")
        };
        let (kind, small) = (e.file_type()?, name.to_lowercase());
        if kind.is_file() && known.contains(&small) {
            c.ours.push(name.into());
        } else if kind.is_dir() && known.iter().any(|k| k.starts_with(&format!("{small}\\"))) {
            sort(root, &name, known, c)?;
            c.folders.push(name.into());
        } else {
            c.foreign.push(name.into());
        }
    }
    Ok(())
}

fn content(folder: &Path) -> Result<Content> {
    let mut c = Content::default();
    sort(folder, "", &known(folder), &mut c)?;
    Ok(c)
}

/// `ErrorKind::AlreadyExists` with the folder as text means that the folder belongs to somebody else.
fn look(folder: &Path) -> Result<Found> {
    let foreign = || Err(Error::new(ErrorKind::AlreadyExists, folder.display().to_string()));
    match fs::symlink_metadata(folder) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Found::Nothing),
        Err(e) => Err(e),
        Ok(m) if !m.is_dir() => foreign(),
        Ok(_) if folder.join(LIST).is_file() || folder.join(PROGRAM).is_file() => Ok(Found::Version),
        Ok(_) if content(folder)?.foreign.is_empty() => Ok(Found::Rest),
        Ok(_) => foreign(),
    }
}

fn is_complete(folder: &Path) -> bool {
    let n = listed(folder).unwrap_or_else(|| names(FIRST_RELEASE.lines()));
    n.contains(PROGRAM) && n.iter().all(|n| folder.join(n).is_file())
}

/// Deletes our files. Foreign ones move to `rescue`, without it they stay, and so does the folder.
fn clear(folder: &Path, rescue: Option<&Path>, keep: Option<&str>) -> Result<()> {
    let folders = clear_files(folder, rescue, keep)?;
    clear_folders(&folders)
}

/// Returns the folders that may be empty now, the innermost first.
fn clear_files(folder: &Path, rescue: Option<&Path>, keep: Option<&str>) -> Result<Vec<PathBuf>> {
    if look(folder)? == Found::Nothing {
        return Ok(Vec::new());
    }
    let mut c = content(folder)?;
    if let Some(to) = rescue {
        for name in &c.foreign {
            let new = free(to, name);
            if let Some(parent) = new.parent() {
                fs::create_dir_all(parent)?;
            }
            retry(|| fs::rename(folder.join(name), &new))?;
        }
    }
    // Without its program the folder no longer counts as complete, with its list it still counts as ours
    let is = |p: &Path, name: &str| p.as_os_str().eq_ignore_ascii_case(name);
    c.ours.sort_by_key(|p| (is(p, LIST), !is(p, PROGRAM)));
    for name in c.ours.iter().filter(|p| !keep.is_some_and(|k| is(p, k))) {
        retry(|| fs::remove_file(folder.join(name)))?;
    }
    Ok(c.folders
        .iter()
        .map(|n| folder.join(n))
        .chain([folder.into()])
        .collect())
}

fn clear_folders(folders: &[PathBuf]) -> Result<()> {
    for name in folders {
        match retry(|| fs::remove_dir(name)) {
            Err(e) if e.kind() != ErrorKind::DirectoryNotEmpty => return Err(e),
            _ => {}
        }
    }
    Ok(())
}

/// A name that does not exist yet
fn free(folder: &Path, name: &Path) -> PathBuf {
    let mut path = folder.join(name);
    let mut n = 2;
    while fs::symlink_metadata(&path).is_ok() {
        path = folder.join(format!("{} ({n})", name.display()));
        n += 1;
    }
    path
}

/// Repairs what a power failure left behind, and returns whether a version is installed.
fn tidy(target: &Path, patience: Duration) -> Result<bool> {
    let (stage, old) = (beside(target, "new"), beside(target, "old"));
    let mut found = look(target)?;
    if found == Found::Rest {
        // The remover may still show its last window
        system::close(target, patience)?;
        clear(target, None, None)?;
        found = Found::Nothing;
    }
    if found == Found::Version {
        clear(&old, Some(target), None)?;
    } else if look(&old)? == Found::Version && is_complete(&old) {
        retry(|| fs::rename(&old, target))?;
        found = Found::Version;
    }
    clear(&stage, None, None)?;
    // Only foreign files can be left
    look(&stage)?;
    Ok(found == Found::Version)
}

/// Puts the files in place.
///
/// `ErrorKind::ResourceBusy` means the app is still working, `WouldBlock` that it runs for another user.
pub fn install(target: &Path, files: &[(String, Vec<u8>)], patience: Duration) -> Result<()> {
    system::step_out();
    let update = tidy(target, patience)?;
    let (stage, old) = (beside(target, "new"), beside(target, "old"));
    let list: String = files.iter().map(|f| format!("{}\n", f.0)).collect();
    let r = (|| {
        for (name, d) in [(LIST, list.as_bytes())]
            .into_iter()
            .chain(files.iter().map(|f| (f.0.as_str(), f.1.as_slice())))
        {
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
    if r.is_err() {
        let _ = clear(&stage, None, None);
        return r;
    }
    // Whatever stays because it is in use disappears with the next installation
    let _ = clear(&old, Some(target), None);
    Ok(())
}

/// Removes our files. With `keep_remover` the running program itself stays.
pub fn remove(target: &Path, keep_remover: bool, patience: Duration) -> Result<()> {
    system::step_out();
    if look(target)? != Found::Nothing {
        system::close(target, patience)?;
        let folders = clear_files(target, None, keep_remover.then_some(REMOVER))?;
        // Without its files the version is gone. An empty folder that somebody has open must not stop the rest.
        let _ = clear_folders(&folders);
    }
    for kind in ["old", "new"] {
        let _ = clear(&beside(target, kind), None, None);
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
