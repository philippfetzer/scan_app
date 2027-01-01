//! A session is a folder with the untouched scans and one file that lists pages, order and editing steps.
//!
//! A page counts as saved only once its image and the session file are on disk.
use crate::{
    Error, Result, files,
    imaging::{self, Findings, Steps},
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub const VERSION: u32 = 2;
const FILE: &str = "session.json";
const BACKUP: &str = "session.bak";
const LOCK: &str = "session.lock";
/// Beginning of the names of folders that are being deleted. No session can have such a name.
const DELETED: &str = "~deleted-";
const MAX_INDEX: u64 = 16 << 20;
// The scanner accepts up to two bytes per pixel plus one MiB of headers.
const MAX_SCAN: u64 = 300 << 20;

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn original(folder: &Path, id: &str) -> Result<Vec<u8>> {
    if !valid_id(id) {
        return Err(Error::NotFound);
    }
    files::read_limited(&folder.join(format!("{id}.jpg")), MAX_SCAN)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Page {
    pub id: String,
    pub width: u32,
    pub height: u32,
    pub dpi: u32,
    /// Milliseconds since 1970 in UTC
    pub scanned: i64,
    #[serde(default)]
    pub offset: Option<i32>,
    #[serde(default)]
    pub steps: Steps,
    /// Recommended rotation in degrees, if the page looks crooked
    #[serde(default)]
    pub skew: f32,
    #[serde(default)]
    pub blank: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Data {
    pub version: u32,
    pub name: String,
    #[serde(default)]
    pub order: u64,
    #[serde(default)]
    pub created_offset: Option<i32>,
    #[serde(default)]
    pub changed_offset: Option<i32>,
    /// Removed originals stay on disk. Changing membership needs only one atomic metadata swap.
    #[serde(default)]
    pub removed: Vec<String>,
    #[serde(default)]
    pub needs_review: bool,
    pub created: i64,
    pub changed: i64,
    /// All pages were exported and nothing changed since.
    pub exported: bool,
    pub pages: Vec<Page>,
}

/// Entry in the list of sessions
#[derive(Clone, Debug, PartialEq)]
pub struct Summary {
    pub id: String,
    pub name: String,
    pub changed: i64,
    pub order: u64,
    pub changed_offset: Option<i32>,
    pub pages: usize,
    pub exported: bool,
    pub first: Option<Page>,
    /// Why this session cannot be opened at the moment. It is listed nevertheless, so that nobody thinks it is lost.
    pub problem: Option<Error>,
}

pub fn now() -> i64 {
    millis(SystemTime::now())
}

fn millis(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// Folder that holds all sessions
#[derive(Clone, Debug)]
pub struct Store(PathBuf);

impl Store {
    pub fn new(folder: impl Into<PathBuf>) -> Result<Self> {
        let folder = folder.into();
        fs::create_dir_all(&folder)?;
        // Rests of a deletion that was interrupted
        for e in fs::read_dir(&folder).into_iter().flatten().flatten() {
            if e.file_name()
                .to_str()
                .and_then(|n| n.strip_prefix(DELETED))
                .and_then(|id| id.split_once('-'))
                .is_some_and(|(stamp, n)| {
                    stamp.len() == 13
                        && stamp.bytes().all(|b| b.is_ascii_digit())
                        && !n.is_empty()
                        && n.len() <= 3
                        && n.bytes().all(|b| b.is_ascii_digit())
                })
                && e.file_type().is_ok_and(|t| t.is_dir())
            {
                let _ = fs::remove_dir_all(e.path());
            }
        }
        Ok(Self(folder))
    }

    pub fn folder(&self) -> &Path {
        &self.0
    }

    pub fn list(&self) -> Vec<Summary> {
        let mut out: Vec<Summary> = fs::read_dir(&self.0)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let id = e.file_name().into_string().ok()?;
                if !e.file_type().ok()?.is_dir() {
                    return None;
                }
                self.path(&id).ok()?;
                let (d, recovered, problem) = match read(&e.path()) {
                    Ok((d, recovered)) => (d, recovered, None),
                    // Nothing in there, for example a session that is just being created
                    Err(Error::NotFound) => return None,
                    Err(e) => (Data::empty(created(&id), 0), false, Some(e)),
                };
                Some(Summary {
                    name: d.name,
                    changed: d.changed,
                    pages: if recovered && d.pages.is_empty() {
                        images(&e.path()).len() + staged_scans(&e.path())
                    } else {
                        d.pages.len()
                    },
                    order: d.order,
                    changed_offset: d.changed_offset,
                    exported: d.exported,
                    // A recovered index may predate a redaction.
                    first: if d.needs_review {
                        None
                    } else {
                        d.pages.into_iter().next()
                    },
                    id,
                    problem,
                })
            })
            .collect();
        out.sort_by_key(|s| std::cmp::Reverse((s.order, s.changed)));
        out
    }

    /// A new session. It disappears again if it is closed without ever getting a page.
    pub fn create(&self, name: &str) -> Result<Session> {
        let mut s = self.begin(name)?;
        s.save()?;
        Ok(s)
    }

    fn begin(&self, name: &str) -> Result<Session> {
        let created = now();
        for n in 0..1000 {
            let folder = self.0.join(format!("{created:013}-{n}"));
            match fs::create_dir(&folder) {
                Ok(()) => {
                    let lock = lock(&folder).inspect_err(|_| {
                        let _ = fs::remove_dir(&folder);
                    })?;
                    let offset = Some(crate::time::offset(created));
                    return Ok(Session {
                        folder,
                        data: Data {
                            name: name.into(),
                            created_offset: offset,
                            changed_offset: offset,
                            ..Data::empty(created, next_order(&self.0))
                        },
                        missing: 0,
                        fresh: true,
                        pending: None,
                        lock: Some(lock),
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.into()),
            }
        }
        Err(Error::System("no free session name".into()))
    }

    /// A new session with this scan. Only fails if the image itself cannot be stored. Without its entry in the list the
    /// page is still found when the session is opened again.
    pub fn keep(&self, jpeg: &[u8], dpi: u32) -> Result<(Session, Page)> {
        let mut s = self.begin("")?;
        let page = match (s.insert(0, jpeg, dpi, None), s.pending.take()) {
            (Ok(page), _) => page,
            (Err(_), Some(page)) => {
                s.data.pages.push(page.clone());
                page
            }
            (Err(e), None) => return Err(e),
        };
        Ok((s, page))
    }

    fn path(&self, id: &str) -> Result<PathBuf> {
        // Never leaves the folder, wherever the name comes from
        if !valid_id(id) {
            return Err(Error::NotFound);
        }
        Ok(self.0.join(id))
    }

    /// Opens a session for editing. Only one window can do that at a time.
    pub fn open(&self, id: &str) -> Result<Session> {
        let folder = self.path(id)?;
        let gate = self.gate()?;
        let lock = lock(&folder)?;
        drop(gate);
        let (mut data, recovered) = read(&folder)?;
        // Keep the damaged file for a closer look. As long as that is impossible, it is not replaced.
        let kept = !recovered
            || files::read_limited(&folder.join(FILE), MAX_INDEX).map_or(true, |d| {
                files::save_unique(&folder, "damaged-session", "json", &d).is_ok()
            });
        let mut repaired = false;
        let before = data.pages.len();
        data.pages.retain(|page| {
            let path = folder.join(format!("{}.jpg", page.id));
            if self.path(&page.id).is_err() {
                return false;
            }
            let there = |p: &Path| p.try_exists().unwrap_or(true);
            if there(&path) {
                return true;
            }
            // Older clients renamed before updating the index. If the image is really gone, the others still count.
            let old = path.with_extension("removed");
            repaired |= fs::rename(&old, &path).is_ok();
            there(&path) || there(&old)
        });
        let missing = before - data.pages.len();
        // Images that made it to disk but not into the list, for example after a power cut
        rescue_staged(&folder);
        let mut found = false;
        let known: std::collections::HashSet<_> = data
            .removed
            .iter()
            .chain(data.pages.iter().map(|p| &p.id))
            .cloned()
            .collect();
        for id in images(&folder) {
            if known.contains(&id) {
                continue;
            }
            if let Some(p) = original(&folder, &id).ok().and_then(|d| imaging::size(&d).ok()) {
                data.pages.push(Page {
                    offset: None,
                    scanned: id.get(..13).and_then(|t| t.parse().ok()).unwrap_or(data.created),
                    id,
                    width: p.0,
                    height: p.1,
                    dpi: dpi_from_size(p),
                    steps: Steps::default(),
                    skew: 0.0,
                    blank: false,
                });
                found = true;
            }
        }
        let mut s = Session {
            folder,
            data,
            missing,
            fresh: false,
            pending: None,
            lock: Some(lock),
        };
        if recovered || found || repaired || missing > 0 {
            s.data.needs_review = true;
            s.data.exported = false;
            // If this fails, the next time finds the same again
            if kept {
                let _ = s.save();
            }
        }
        Ok(s)
    }

    fn gate(&self) -> Result<File> {
        gate(&self.0)
    }

    /// Deletes a session completely or, if one of its files is in use, not at all.
    pub fn delete(&self, id: &str) -> Result<()> {
        self.delete_if(id, None)
    }

    /// Check the exact exported revision under the same gate as opening and deleting.
    pub fn delete_if(&self, id: &str, expected: Option<&Data>) -> Result<()> {
        let _gate = self.gate()?;
        let folder = self.path(id)?;
        let locked = lock(&folder)?;
        if let Some(snapshot) = expected {
            let (current, recovered) = read(&folder)?;
            if recovered || &current != snapshot || current.needs_review {
                return Err(Error::InUse);
            }
            for entry in fs::read_dir(&folder)? {
                let entry = entry?;
                if !entry.file_type()?.is_file() {
                    return Err(Error::InUse);
                }
                let path = entry.path();
                let name = path.file_name().and_then(|n| n.to_str()).ok_or(Error::InUse)?;
                if matches!(name, FILE | BACKUP | LOCK) {
                    continue;
                }
                if files::is_staged(name) && matches!(staged_scan(&path), Ok(false)) {
                    continue;
                }
                if let Some(id) = name.strip_suffix(".jpg")
                    && (current.pages.iter().any(|p| p.id == id) || current.removed.iter().any(|p| p == id))
                {
                    continue;
                }
                // Never recursively delete an unfamiliar file (including a newly exported document).
                return Err(Error::InUse);
            }
        }
        drop(locked);
        // Renaming works for all files or none, and nobody can open the session under the new name
        let gone = self.0.join(format!("{DELETED}{id}"));
        let mut tries = 0;
        while let Err(e) = fs::rename(&folder, &gone) {
            // A preview that is just being loaded is done in a moment
            tries += 1;
            if e.kind() != std::io::ErrorKind::PermissionDenied {
                return Err(e.into());
            } else if tries == 10 {
                return Err(Error::InUse);
            }
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
        // What cannot be removed now is removed at the next start
        let _ = fs::remove_dir_all(gone);
        Ok(())
    }

    /// Original image of a page, also while another window has the session open
    pub fn original(&self, session: &str, page: &str) -> Result<Vec<u8>> {
        original(&self.path(session)?, page)
    }
}

/// Only used for rescued pages: their resolution is no longer known.
fn dpi_from_size((width, height): (u32, u32)) -> u32 {
    let long = width.max(height);
    *[100, 200, 300, 600, 1200]
        .iter()
        .min_by_key(|d| (long * 10 / *d).abs_diff(117))
        .unwrap_or(&300)
}

fn lock(folder: &Path) -> Result<File> {
    Ok(OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .open(folder.join(LOCK))?)
}

fn gate(root: &Path) -> Result<File> {
    let guard = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(root.join("sessions.lock"))?;
    guard.lock()?;
    Ok(guard)
}

/// Time in the name of a session folder
fn created(id: &str) -> i64 {
    id.get(..13).and_then(|t| t.parse().ok()).unwrap_or_else(now)
}

/// Pages on the disk in the order in which they were scanned, whether they are in the list or not
fn images(folder: &Path) -> Vec<String> {
    let mut all: Vec<String> = fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| Some(e.file_name().to_str()?.strip_suffix(".jpg")?.to_owned()))
        .filter(|id| valid_id(id))
        .collect();
    all.sort();
    all
}

// Check only the ends while listing sessions. Full validation happens under the editor lock.
fn staged_scan(path: &Path) -> std::io::Result<bool> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = File::open(path)?;
    let len = f.metadata()?.len();
    let mut header = [0; 2];
    if len < 4 {
        return Ok(false);
    }
    f.read_exact(&mut header)?;
    if header != [0xff, 0xd8] {
        return Ok(false);
    }
    let mut tail = vec![0; len.min(1024) as usize];
    f.seek(SeekFrom::Start(len.saturating_sub(1024)))?;
    f.read_exact(&mut tail)?;
    Ok(tail.windows(2).any(|w| w == [0xff, 0xd9]))
}

fn staged_scans(folder: &Path) -> usize {
    fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_str().is_some_and(files::is_staged) && staged_scan(&e.path()).unwrap_or(false))
        .count()
}

/// A complete scan that was not renamed anymore before the power went becomes a page. Everything else stays where it is.
fn rescue_staged(folder: &Path) {
    for e in fs::read_dir(folder).into_iter().flatten().flatten() {
        if !e.file_name().to_str().is_some_and(files::is_staged) {
            continue;
        }
        let complete = files::read_limited(&e.path(), MAX_SCAN).is_ok_and(|d| {
            let end = d.get(d.len().saturating_sub(1024)..).unwrap_or_default();
            d.starts_with(&[0xff, 0xd8]) && end.windows(2).any(|w| w == [0xff, 0xd9]) && imaging::decode(&d).is_ok()
        });
        let time = e.metadata().and_then(|m| m.modified()).map_or_else(|_| now(), millis);
        if complete {
            let _ = files::publish(&e.path(), &folder.join(format!("{}.jpg", free_id(folder, time))));
        }
    }
}

fn free_id(folder: &Path, time: i64) -> String {
    let mut n = 0u32;
    loop {
        let id = format!("{time:013}-{n}");
        if !["jpg", "removed"]
            .iter()
            .any(|x| folder.join(format!("{id}.{x}")).exists())
        {
            return id;
        }
        n += 1;
    }
}

/// Number for the next change. The counter is only a shortcut: if it is lost, damaged or locked, the sessions themselves
/// tell how far it had come. Nothing here may keep a scan from being stored.
fn next_order(root: &Path) -> u64 {
    let guard = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(root.join("order.lock"))
        .and_then(|f| f.lock().map(|()| f));
    let path = root.join("order");
    let last = fs::read_to_string(&path)
        .ok()
        .and_then(|t| t.trim().parse::<u64>().ok())
        .filter(|n| *n < u64::MAX);
    let order = last.unwrap_or_else(|| highest(root)).saturating_add(1);
    if guard.is_ok() {
        let _ = files::replace(&path, order.to_string().as_bytes());
    }
    order
}

fn highest(root: &Path) -> u64 {
    fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| Some(read(&e.path()).ok()?.0.order))
        .max()
        .unwrap_or(0)
}

fn read(folder: &Path) -> Result<(Data, bool)> {
    #[derive(Deserialize)]
    struct Version {
        version: u32,
    }
    for name in [FILE, BACKUP] {
        let text = match files::read_limited(&folder.join(name), MAX_INDEX) {
            Ok(data) => data,
            // Used by another program for the moment, there is nothing to repair
            Err(e @ (Error::InUse | Error::TooLarge)) => return Err(e),
            // Missing, or on a damaged part of the disk
            Err(_) => continue,
        };
        if serde_json::from_slice::<Version>(&text).is_ok_and(|v| v.version > VERSION) {
            return Err(Error::Newer);
        }
        if let Ok(mut d) = serde_json::from_slice::<Data>(&text) {
            // Previews also use the stored dimensions to position and clear redactions.
            for page in &d.pages {
                imaging::check_size(page.width, page.height)?;
            }
            if d.version < 2 {
                for p in &mut d.pages {
                    if !p.steps.redact.is_empty() {
                        p.steps.mask_angle = p.steps.angle;
                        d.needs_review = true;
                        d.exported = false;
                    }
                }
                d.version = VERSION;
            }
            if name == BACKUP {
                d.needs_review = true;
                d.exported = false;
            }
            return Ok((d, name == BACKUP));
        }
    }
    // Both files are gone or damaged: the images alone are enough to rebuild the session
    fs::read_dir(folder)?;
    // A panel scan can lose power before even the first image gets its final name.
    if images(folder).is_empty() && staged_scans(folder) == 0 {
        return Err(Error::NotFound);
    }
    let created = created(folder.file_name().and_then(|n| n.to_str()).unwrap_or_default());
    Ok((
        Data {
            needs_review: true,
            ..Data::empty(created, 0)
        },
        true,
    ))
}

impl Data {
    fn empty(created: i64, order: u64) -> Self {
        Self {
            version: VERSION,
            name: String::new(),
            order,
            created_offset: None,
            changed_offset: None,
            removed: Vec::new(),
            needs_review: false,
            created,
            changed: created,
            exported: false,
            pages: Vec::new(),
        }
    }
}

#[derive(Debug)]
pub struct Session {
    folder: PathBuf,
    pub data: Data,
    /// Pages of the list whose image was gone when the session was opened
    pub missing: usize,
    /// Created by this program and not opened from the disk
    fresh: bool,
    /// Image that is on the disk while its entry could not be saved
    pending: Option<Page>,
    /// Only empty while the session is being dropped
    lock: Option<File>,
}

impl Drop for Session {
    /// If the first scan could not be stored, nothing is left behind.
    fn drop(&mut self) {
        let unused = self.fresh && self.data.pages.is_empty() && self.data.removed.is_empty();
        if !unused || !images(&self.folder).is_empty() {
            return;
        }
        let _gate = self.folder.parent().map(gate);
        drop(self.lock.take());
        for name in [FILE, BACKUP, LOCK] {
            let _ = fs::remove_file(self.folder.join(name));
        }
        let _ = fs::remove_dir(&self.folder);
    }
}

impl Session {
    pub fn id(&self) -> String {
        self.folder
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// Stores a page and what a look at it reveals, without changing it.
    pub fn add(&mut self, at: usize, jpeg: &[u8], dpi: u32) -> Result<Page> {
        let mut page = self.insert(at, jpeg, dpi, None)?;
        if let Ok(found) = imaging::decode(jpeg).map(|i| imaging::examine(&i)) {
            // The page is stored already, so a failure here must not look like one that needs another try
            if self.correct(&page.id, found, Steps::default()).is_ok() {
                (page.skew, page.blank) = (found.angle, found.blank);
            }
        }
        Ok(page)
    }

    /// Stores a page as it was scanned, before anything else is done with it. `replace` takes the place of another page.
    ///
    /// The image is safe on the disk first. If the list cannot be saved, the image stays: the next attempt with the same
    /// scan continues there, otherwise it is found when the session is opened again.
    pub fn insert(&mut self, at: usize, jpeg: &[u8], dpi: u32, replace: Option<&str>) -> Result<Page> {
        if replace.is_some_and(|old| !self.data.pages.iter().any(|p| p.id == old)) {
            return Err(Error::NotFound);
        }
        let page = match self.pending.take() {
            Some(p) if p.dpi == dpi && self.original(&p.id).is_ok_and(|d| d == jpeg) => p,
            _ => self.write(jpeg, dpi)?,
        };
        let result = self.change(|data| {
            let index = if let Some(old) = replace {
                let i = data.pages.iter().position(|p| p.id == old).ok_or(Error::NotFound)?;
                data.removed.push(data.pages.remove(i).id);
                i
            } else {
                at.min(data.pages.len())
            };
            data.pages.insert(index, page.clone());
            Ok(())
        });
        if let Err(e) = result {
            self.pending = Some(page);
            return Err(e);
        }
        Ok(page)
    }

    fn write(&self, jpeg: &[u8], dpi: u32) -> Result<Page> {
        if jpeg.len() as u64 > MAX_SCAN {
            return Err(Error::TooLarge);
        }
        let (width, height) = imaging::size(jpeg)?;
        let scanned = now();
        let id = free_id(&self.folder, scanned);
        files::original(&self.folder.join(format!("{id}.jpg")), jpeg)?;
        Ok(Page {
            id,
            width,
            height,
            dpi,
            scanned,
            offset: Some(crate::time::offset(scanned)),
            steps: Steps::default(),
            skew: 0.0,
            blank: false,
        })
    }

    /// Takes over what the automatic correction found, after the page was stored. Steps that are already there stay.
    pub fn correct(&mut self, page: &str, found: Findings, steps: Steps) -> Result<()> {
        self.change(|data| {
            let p = data.pages.iter_mut().find(|p| p.id == page).ok_or(Error::NotFound)?;
            (p.skew, p.blank) = (found.angle, found.blank);
            if p.steps.is_original() {
                p.steps = steps;
            }
            Ok(())
        })
    }

    /// Roll back the in-memory state when the new metadata cannot be committed.
    pub fn change(&mut self, edit: impl FnOnce(&mut Data) -> Result<()>) -> Result<()> {
        let old = self.data.clone();
        let result = edit(&mut self.data).and_then(|()| self.touch());
        if result.is_err() {
            self.data = old;
        }
        result
    }

    pub fn original(&self, page: &str) -> Result<Vec<u8>> {
        original(&self.folder, page)
    }

    /// Takes a page out of the list. Its image stays on disk until the session is deleted, see [`Self::restore`].
    pub fn remove(&mut self, page: &str) -> Result<Option<(usize, Page)>> {
        let Some(i) = self.data.pages.iter().position(|p| p.id == page) else {
            return Ok(None);
        };
        let page = self.data.pages.get(i).ok_or(Error::NotFound)?.clone();
        self.change(|d| {
            d.removed.push(d.pages.remove(i).id);
            Ok(())
        })?;
        Ok(Some((i, page)))
    }

    pub fn restore(&mut self, at: usize, page: Page) -> Result<()> {
        self.change(|d| {
            let i = d.removed.iter().position(|id| *id == page.id).ok_or(Error::NotFound)?;
            d.removed.remove(i);
            d.pages.insert(at.min(d.pages.len()), page);
            Ok(())
        })
    }

    /// Saves changes to pages or name. The session then counts as not exported.
    pub fn touch(&mut self) -> Result<()> {
        self.data.order = next_order(self.folder.parent().ok_or(Error::NotFound)?);
        self.data.changed = now();
        self.data.changed_offset = Some(crate::time::offset(self.data.changed));
        self.data.exported = false;
        self.save()
    }

    pub fn save(&mut self) -> Result<()> {
        let text = serde_json::to_vec_pretty(&self.data).map_err(|e| Error::System(e.to_string()))?;
        if text.len() as u64 > MAX_INDEX {
            return Err(Error::TooLarge);
        }
        let path = self.folder.join(FILE);
        // The primary swap is the commit point. A failed mirror update must not cause a duplicate retry.
        files::replace(&path, &text)?;
        let _ = files::replace(&self.folder.join(BACKUP), &text);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg(n: u8) -> Vec<u8> {
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut out)
            .encode(&[n; 64 * 64], 64, 64, image::ExtendedColorType::L8)
            .unwrap();
        out
    }

    fn store(name: &str) -> Store {
        let d = std::env::temp_dir().join(format!("mescan-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        Store::new(d).unwrap()
    }

    #[test]
    fn damaged_session_file_loses_no_page() {
        let st = store("damaged");
        let mut s = st.create("Tax").unwrap();
        for n in 0..3 {
            s.add(9, &jpeg(n), 300).unwrap();
        }
        let id = s.id();
        assert_eq!(st.open(&id).unwrap_err(), Error::InUse);
        drop(s);
        let f = st.folder().join(&id);
        for damage in [&b""[..], b"{\"version\":1", b"\0\0\0"] {
            fs::write(f.join(FILE), damage).unwrap();
            assert_eq!(st.open(&id).unwrap().data.pages.len(), 3, "backup and orphans");
            fs::write(f.join(FILE), damage).unwrap();
            fs::write(f.join(BACKUP), damage).unwrap();
            assert_eq!(st.open(&id).unwrap().data.pages.len(), 3, "images only");
            assert_eq!(st.list().len(), 1);
        }
        fs::write(f.join(FILE), b"{\"version\":99}").unwrap();
        fs::remove_file(f.join(BACKUP)).unwrap();
        assert_eq!(st.open(&id).unwrap_err(), Error::Newer);
        fs::remove_dir_all(st.folder()).unwrap();
    }

    /// Simulates a power cut after every single step of adding a page.
    #[test]
    fn interruption_at_any_point_keeps_confirmed_pages() {
        let st = store("cut");
        let mut s = st.create("").unwrap();
        s.add(9, &jpeg(1), 300).unwrap();
        let id = s.id();
        drop(s);
        let f = st.folder().join(&id);
        let good = fs::read(f.join(FILE)).unwrap();
        let late = f.join("9999999999999-0.jpg");
        let check = |pages: usize| {
            let s = st.open(&id).unwrap();
            assert_eq!(s.data.pages.len(), pages);
            for p in &s.data.pages {
                s.original(&p.id).unwrap();
            }
        };
        fs::write(late.with_extension("part"), &jpeg(2)[..100]).unwrap();
        check(1);
        fs::write(&late, jpeg(2)).unwrap();
        check(2);
        fs::write(f.join(FILE), &good).unwrap();
        fs::write(f.join("session.new"), b"{").unwrap();
        check(2);
        fs::remove_dir_all(st.folder()).unwrap();
    }

    #[test]
    fn removed_pages_stay_gone_and_can_return() {
        let st = store("remove");
        let mut s = st.create("").unwrap();
        let a = s.add(0, &jpeg(1), 300).unwrap();
        s.add(1, &jpeg(2), 300).unwrap();
        let (at, p) = s.remove(&a.id).unwrap().unwrap();
        let id = s.id();
        drop(s);
        let mut s = st.open(&id).unwrap();
        assert_eq!(s.data.pages.len(), 1);
        s.restore(at, p).unwrap();
        assert_eq!(s.data.pages[0].id, a.id);
        drop(s);
        assert_eq!(st.open("../x").unwrap_err(), Error::NotFound);
        st.delete(&id).unwrap();
        assert!(st.list().is_empty());
        fs::remove_dir_all(st.folder()).unwrap();
    }
}
