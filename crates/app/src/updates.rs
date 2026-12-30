//! New versions: a quiet look once a day, installing only when the user asks for it.
use crate::{config, shell};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use update::{Error, Ready, Source, is_newer};

pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
const DAY: i64 = 24 * 3600 * 1000;

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    checked: i64,
    /// Latest version that was found
    pub version: String,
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
        std::fs::read(file())
            .ok()
            .and_then(|d| serde_json::from_slice(&d).ok())
            .unwrap_or_default()
    }

    fn save(&self) {
        if let Ok(d) = serde_json::to_vec(self) {
            let _ = document::files::replace(&file(), &d);
        }
    }

    /// Version to offer, unless the user skipped it
    pub fn offer(&self) -> Option<&str> {
        (is_newer(&self.version, CURRENT) && self.version != self.skipped).then_some(self.version.as_str())
    }

    fn due(&self, now: i64) -> bool {
        // A clock that was set back must not stop the search for years
        !(0..DAY).contains(&(now - self.checked))
    }
}

/// Asks for the latest release. `None` if this is the latest one.
pub fn check() -> Result<Option<String>, Error> {
    let r = Source::default().check(CURRENT);
    let mut s = State::load();
    if r != Err(Error::Offline) {
        s.checked = document::session::now();
    }
    if let Ok(found) = &r {
        s.version = found.as_ref().map(|m| m.version.clone()).unwrap_or_default();
    }
    s.save();
    r.map(|m| m.map(|m| m.version))
}

/// For the tray: runs in a process of its own, so that the tray stays small. Prints a version to announce.
pub fn run_quietly() -> i32 {
    if check().is_ok() {
        let mut s = State::load();
        if let Some(v) = s.offer().map(str::to_owned)
            && s.announced != v
        {
            println!("{v}");
            s.announced = v;
            s.save();
        }
    }
    0
}

pub fn is_due() -> bool {
    config::Settings::load().updates && State::load().due(document::session::now())
}

pub fn skip() {
    let mut s = State::load();
    s.skipped.clone_from(&s.version);
    s.save();
}

/// Downloads and checks the installer.
pub fn download() -> Result<Ready, Error> {
    let source = Source::default();
    let m = source.check(CURRENT)?.ok_or(Error::Offline)?;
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
    let mut s = State::load();
    s.reopen = session.unwrap_or_default().into();
    s.save();
}

/// Clears up after an update and returns the session that was open before.
pub fn finished() -> Option<String> {
    let _ = std::fs::remove_dir_all(folder());
    let mut s = State::load();
    if s.reopen.is_empty() {
        return None;
    }
    let session = std::mem::take(&mut s.reopen);
    s.save();
    Some(session)
}

#[cfg(test)]
mod tests {
    use super::*;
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
    }
}
