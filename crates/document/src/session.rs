//! A session is a folder with the untouched scans and one file that lists pages, order and editing steps.
//!
//! A page counts as saved only once its image and the session file are on disk.
use crate::{Error, Result, files, imaging::Steps};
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
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// Folder that holds all sessions
#[derive(Clone, Debug)]
pub struct Store(PathBuf);

impl Store {
    pub fn new(folder: impl Into<PathBuf>) -> Result<Self> {
        let folder = folder.into();
        fs::create_dir_all(&folder)?;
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
                let (d, _) = read(&e.path()).ok()?;
                Some(Summary {
                    id,
                    name: d.name,
                    changed: d.changed,
                    pages: d.pages.len(),
                    order: d.order,
                    changed_offset: d.changed_offset,
                    exported: d.exported,
                    first: d.pages.into_iter().next(),
                })
            })
            .collect();
        out.sort_by_key(|s| std::cmp::Reverse((s.order, s.changed)));
        out
    }

    pub fn create(&self, name: &str) -> Result<Session> {
        let created = now();
        for n in 0..1000 {
            let folder = self.0.join(format!("{created:013}-{n}"));
            match fs::create_dir(&folder) {
                Ok(()) => {
                    let mut s = Session {
                        _lock: lock(&folder)?,
                        folder,
                        data: Data {
                            version: VERSION,
                            name: name.into(),
                            order: next_order(&self.0)?,
                            created_offset: Some(crate::time::offset(created)),
                            changed_offset: Some(crate::time::offset(created)),
                            needs_review: false,
                            removed: vec![],
                            created,
                            changed: created,
                            exported: false,
                            pages: Vec::new(),
                        },
                    };
                    s.save()?;
                    return Ok(s);
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.into()),
            }
        }
        Err(Error::System("no free session name".into()))
    }

    fn path(&self, id: &str) -> Result<PathBuf> {
        // Never leaves the folder, wherever the name comes from
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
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
        if recovered && folder.join(FILE).is_file() {
            let bytes = fs::read(folder.join(FILE))?;
            files::save_unique(&folder, "damaged-session", "json", &bytes)?;
        }
        let mut repaired = false;
        for page in &data.pages {
            self.path(&page.id)?;
            let path = folder.join(format!("{}.jpg", page.id));
            if !path.try_exists()? {
                // Older clients renamed before updating the index.
                fs::rename(path.with_extension("removed"), &path)?;
                repaired = true;
            }
        }
        if data.version > VERSION {
            return Err(Error::Newer);
        }
        // Images that made it to disk but not into the list, for example after a power cut
        let mut lost: Vec<String> = fs::read_dir(&folder)?
            .flatten()
            .filter_map(|e| Some(e.file_name().to_str()?.strip_suffix(".jpg")?.to_owned()))
            .filter(|id| self.path(id).is_ok() && !data.removed.contains(id) && !data.pages.iter().any(|p| p.id == *id))
            .collect();
        lost.sort();
        let mut found = false;
        for id in lost {
            if let Some(p) = fs::read(folder.join(format!("{id}.jpg")))
                .ok()
                .and_then(|d| crate::imaging::size(&d).ok())
            {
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
            _lock: lock,
        };
        if recovered || found || repaired {
            s.data.needs_review = true;
            s.data.exported = false;
            s.save()?;
        }
        Ok(s)
    }

    fn gate(&self) -> Result<File> {
        let guard = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(self.0.join("sessions.lock"))?;
        guard.lock()?;
        Ok(guard)
    }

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
                let path = entry?.path();
                let name = path.file_name().and_then(|n| n.to_str()).ok_or(Error::InUse)?;
                if matches!(name, FILE | BACKUP | "session.lock") {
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
        Ok(fs::remove_dir_all(folder)?)
    }

    /// Original image of a page, also while another window has the session open
    pub fn original(&self, session: &str, page: &str) -> Result<Vec<u8>> {
        let folder = self.path(session)?;
        self.path(page)?;
        Ok(fs::read(folder.join(format!("{page}.jpg")))?)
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
        .open(folder.join("session.lock"))?)
}

fn next_order(root: &Path) -> Result<u64> {
    let guard = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(root.join("order.lock"))?;
    guard.lock()?;
    let path = root.join("order");
    let last = if path.try_exists()? {
        fs::read_to_string(&path)?
            .parse::<u64>()
            .map_err(|_| Error::System("bad session counter".into()))?
    } else {
        0
    };
    let order = last.checked_add(1).ok_or(Error::DiskFull)?;
    files::replace(&path, order.to_string().as_bytes())?;
    Ok(order)
}

fn read(folder: &Path) -> Result<(Data, bool)> {
    #[derive(Deserialize)]
    struct Version {
        version: u32,
    }
    for name in [FILE, BACKUP] {
        let text = match fs::read(folder.join(name)) {
            Ok(data) => data,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        if serde_json::from_slice::<Version>(&text).is_ok_and(|v| v.version > VERSION) {
            return Err(Error::Newer);
        }
        if let Ok(mut d) = serde_json::from_slice::<Data>(&text) {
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
    let images = fs::read_dir(folder)?
        .flatten()
        .any(|e| e.path().extension().is_some_and(|x| x == "jpg"));
    if !images {
        return Err(Error::NotFound);
    }
    let created = folder
        .file_name()
        .and_then(|n| n.to_str()?.get(..13)?.parse().ok())
        .unwrap_or_else(now);
    Ok((
        Data {
            order: 0,
            created_offset: None,
            changed_offset: None,
            removed: vec![],
            needs_review: true,
            version: VERSION,
            name: String::new(),
            created,
            changed: created,
            exported: false,
            pages: Vec::new(),
        },
        true,
    ))
}

#[derive(Debug)]
pub struct Session {
    folder: PathBuf,
    pub data: Data,
    _lock: File,
}

impl Session {
    pub fn id(&self) -> String {
        self.folder
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    pub fn add(&mut self, at: usize, jpeg: &[u8], dpi: u32) -> Result<Page> {
        let analysis = crate::imaging::examine(&crate::imaging::decode(jpeg)?);
        self.insert(at, jpeg, dpi, analysis, Steps::default(), None)
    }

    /// The original is durable before publication. A replacement changes both memberships together.
    pub fn insert(
        &mut self,
        at: usize,
        jpeg: &[u8],
        dpi: u32,
        analysis: crate::imaging::Findings,
        steps: Steps,
        replace: Option<&str>,
    ) -> Result<Page> {
        let (width, height) = crate::imaging::size(jpeg)?;
        let scanned = now();
        let suffix = (0..10000)
            .find(|n| {
                !self.folder.join(format!("{scanned:013}-{n}.jpg")).exists()
                    && !self.folder.join(format!("{scanned:013}-{n}.removed")).exists()
            })
            .ok_or(Error::DiskFull)?;
        let id = format!("{scanned:013}-{suffix}");
        let path = self.folder.join(format!("{id}.jpg"));
        files::original(&path, jpeg)?;
        let page = Page {
            id,
            width,
            height,
            dpi,
            scanned,
            offset: Some(crate::time::offset(scanned)),
            steps,
            skew: analysis.angle,
            blank: analysis.blank,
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
            fs::remove_file(path)?;
            return Err(e);
        }
        Ok(page)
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
        Ok(fs::read(self.folder.join(format!("{page}.jpg")))?)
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
        self.data.order = next_order(self.folder.parent().ok_or(Error::NotFound)?)?;
        self.data.changed = now();
        self.data.changed_offset = Some(crate::time::offset(self.data.changed));
        self.data.exported = false;
        self.save()
    }

    pub fn save(&mut self) -> Result<()> {
        let text = serde_json::to_vec_pretty(&self.data).map_err(|e| Error::System(e.to_string()))?;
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
