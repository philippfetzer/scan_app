//! New versions: a quiet look once a day, installing only when the user asks for it.
use crate::{config, shell};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use update::{Error, Manifest, Ready, Source, is_newer};

pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
const DAY: i64 = 24 * 3600 * 1000;

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    checked: i64,
    /// Latest version that was found
    pub version: String,
    /// Highest version whose signature was right. Releases only ever go up.
    highest: String,
    /// Day on which that version was released, 0 if it does not say so
    pub released: i64,
    /// Last time a list was accepted
    seen: i64,
    /// Version the user does not want
    pub skipped: String,
    /// Version the tray has already announced
    announced: String,
    /// Session that was open before the update
    reopen: String,
}

fn file() -> PathBuf {
    config::data_folder().join("update.json")
}

fn folder() -> PathBuf {
    config::data_folder().join("update")
}

impl State {
    pub fn load() -> Self {
        Self::read(&file()).unwrap_or_default()
    }

    fn read(path: &Path) -> Result<Self, Error> {
        match document::files::read_limited(path, 1 << 20) {
            Ok(d) => serde_json::from_slice(&d).map_err(|_| Error::Storage),
            Err(document::Error::NotFound) => Ok(Self::default()),
            Err(_) => Err(Error::Storage),
        }
    }

    // The tray and the window can finish in either order. Never write a stale highest
    // version back, or accept a download before its version is safely on disk.
    fn modify<T>(path: &Path, change: impl FnOnce(&mut Self) -> T) -> Result<T, Error> {
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path.with_extension("lock"))
            .map_err(|_| Error::Storage)?;
        lock.lock().map_err(|_| Error::Storage)?;
        let mut state = Self::read(path)?;
        let result = change(&mut state);
        let data = serde_json::to_vec(&state).map_err(|_| Error::Storage)?;
        document::files::replace(path, &data).map_err(|_| Error::Storage)?;
        Ok(result)
    }

    /// Version to offer, unless the user skipped it
    pub fn offer(&self) -> Option<&str> {
        (is_newer(&self.version, CURRENT) && self.version != self.skipped).then_some(self.version.as_str())
    }

    /// A signed list stays valid forever, so somebody could present an old one to hide a newer release.
    /// `None` if this version is the latest one.
    fn accept(&mut self, m: Manifest) -> Result<Option<Manifest>, Error> {
        if is_newer(&self.highest, &m.version) || is_newer(CURRENT, &m.version) {
            return Err(Error::Untrusted);
        }
        self.highest.clone_from(&m.version);
        self.released = m.released;
        self.seen = document::session::now();
        let found = Some(m).filter(|m| is_newer(&m.version, CURRENT));
        self.version = found.as_ref().map(|m| m.version.clone()).unwrap_or_default();
        Ok(found)
    }

    /// Last time the search worked, if that was weeks ago. Somebody may be holding back new releases.
    pub fn silent_since(&self, now: i64) -> Option<i64> {
        (self.seen > 0 && now.saturating_sub(self.seen) > 30 * DAY).then_some(self.seen)
    }

    fn due(&self, now: i64) -> bool {
        // A clock that was set back must not stop the search for years
        !(0..DAY).contains(&now.saturating_sub(self.checked))
    }
}

/// Asks for the latest release and remembers the answer. `None` if this is the latest one.
fn latest(source: &Source) -> Result<Option<Manifest>, Error> {
    let r = source.latest();
    if r == Err(Error::Offline) {
        return Err(Error::Offline);
    }
    State::modify(&file(), |s| {
        s.checked = document::session::now();
        r.and_then(|m| s.accept(m))
    })?
}

pub fn check() -> Result<Option<String>, Error> {
    latest(&Source::default()).map(|m| m.map(|m| m.version))
}

/// Printed instead of a version if the list failed the security check
pub const UNTRUSTED: &str = "untrusted";

/// For the tray: runs in a process of its own, so that the tray stays small. Prints a version to announce.
pub fn run_quietly() -> i32 {
    let r = check();
    if r == Err(Error::Untrusted) {
        println!("{UNTRUSTED}");
    }
    if r.is_ok()
        && let Ok(Some(v)) = State::modify(&file(), |s| {
            let v = s.offer().filter(|v| *v != s.announced)?.to_owned();
            s.announced.clone_from(&v);
            Some(v)
        })
    {
        println!("{v}");
    }
    0
}

pub fn is_due() -> bool {
    config::Settings::load().updates && State::load().due(document::session::now())
}

pub fn skip(version: &str) -> Result<(), Error> {
    State::modify(&file(), |s| version.clone_into(&mut s.skipped))
}

/// Downloads and checks the installer.
pub fn download() -> Result<Ready, Error> {
    let source = Source::default();
    let m = latest(&source)?.ok_or(Error::Offline)?;
    source.download(&m, &folder())
}

/// Starts the installer, which closes the app and opens it again. Returns only if that does not happen.
/// `ready` keeps the file locked.
pub fn install(ready: &Ready) -> Result<(), Error> {
    if shell::run_as_administrator(&ready.path, "--update") {
        Ok(())
    } else {
        Err(Error::Storage)
    }
}

/// The session that the new version will open
pub fn reopen(session: Option<&str>) {
    if State::modify(&file(), |s| s.reopen = session.unwrap_or_default().into()).is_err() {
        config::log("could not save the session for reopening");
    }
}

/// Clears up after an update and returns the session that was open before.
pub fn finished() -> Option<String> {
    let _ = std::fs::remove_dir_all(folder());
    if State::load().reopen.is_empty() {
        return None;
    }
    State::modify(&file(), |s| std::mem::take(&mut s.reopen))
        .ok()
        .filter(|id| !id.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn concurrent_changes_keep_the_highest_version_and_unreadable_state() {
        let folder = std::env::temp_dir().join(format!("mescan-update-state-{}", std::process::id()));
        std::fs::create_dir(&folder).unwrap();
        let path = folder.join("update.json");
        let accept = |n| {
            State::modify(&path, |s| {
                s.accept(Manifest {
                    version: format!("999.0.{n}"),
                    released: 1,
                    files: Default::default(),
                })
            })
            .unwrap()
        };
        std::thread::scope(|scope| {
            for n in 1..=8 {
                let accept = &accept;
                scope.spawn(move || {
                    let _ = accept(n);
                });
            }
            scope.spawn(|| State::modify(&path, |s| s.reopen = "session".into()).unwrap());
        });
        assert_eq!(accept(7), Err(Error::Untrusted));
        let s = State::read(&path).unwrap();
        assert_eq!(s.highest, "999.0.8");
        assert_eq!(s.reopen, "session");
        std::fs::write(&path, b"{").unwrap();
        assert_eq!(State::modify(&path, |s| s.reopen.clear()), Err(Error::Storage));
        assert_eq!(std::fs::read(path).unwrap(), b"{");
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn offers_and_intervals() {
        let mut s = State {
            version: "999.0.0".into(),
            checked: 10 * DAY,
            ..State::default()
        };
        assert_eq!(s.offer(), Some("999.0.0"));
        s.skipped = "999.0.0".into();
        assert_eq!(s.offer(), None);
        s.version = CURRENT.into();
        assert_eq!(s.offer(), None);
        assert!(!s.due(10 * DAY + 1) && s.due(11 * DAY) && s.due(9 * DAY));
        s.checked = i64::MIN;
        assert!(s.due(i64::MAX));
    }

    #[test]
    fn an_older_release_is_not_the_latest_one() {
        let release = |version: &str| Manifest {
            version: version.into(),
            released: 7,
            files: Default::default(),
        };
        // The state of 1.0.0 knows no highest version
        let mut s: State = serde_json::from_str(r#"{"checked":1,"version":""}"#).unwrap();
        assert_eq!(s.accept(release(CURRENT)), Ok(None));
        assert_eq!((s.released, s.silent_since(s.seen + 30 * DAY)), (7, None));
        assert_eq!(s.silent_since(s.seen + 31 * DAY), Some(s.seen));
        assert_eq!(State::default().silent_since(31 * DAY), None);
        assert_eq!(s.accept(release("999.1.0")), Ok(Some(release("999.1.0"))));
        for old in ["999.0.9", CURRENT, "0.9.0"] {
            assert_eq!(s.accept(release(old)), Err(Error::Untrusted), "{old}");
            assert_eq!(s.offer(), Some("999.1.0"), "the known release stays on offer");
        }
        assert!(s.accept(release("999.1.0")).is_ok());
        assert_eq!(State::default().accept(release("0.9.0")), Err(Error::Untrusted));
    }
}
