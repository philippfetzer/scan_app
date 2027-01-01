//! Settings and folders. Contains no document names.
use printer::{Fingerprint, Ports, Printer, pairing::Pairing};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
};

/// `%LOCALAPPDATA%\Me.Scan`, for tests another folder through `MESCAN_DATA`
pub fn data_folder() -> PathBuf {
    let folder = std::env::var_os("MESCAN_DATA").map_or_else(
        || {
            std::env::var_os("LOCALAPPDATA")
                .map_or_else(std::env::temp_dir, PathBuf::from)
                .join("Me.Scan")
        },
        PathBuf::from,
    );
    let _ = std::fs::create_dir_all(&folder);
    folder
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Paired {
    pub ip: String,
    pub uuid: String,
    pub fingerprint: String,
    pub model: String,
}

impl Paired {
    pub fn printer(&self) -> Option<Printer> {
        Some(Printer {
            ip: self.ip.parse().ok()?,
            ports: Ports::default(),
            fingerprint: self.fingerprint.parse().ok()?,
            uuid: self.uuid.clone(),
        })
    }

    /// Beginning of the certificate's fingerprint, for people to compare
    pub fn code(&self) -> String {
        self.fingerprint
            .parse()
            .map_or_else(|_| "?".into(), |f: Fingerprint| f.short())
    }
}

impl From<Pairing> for Paired {
    fn from(p: Pairing) -> Self {
        Self {
            ip: p.printer.ip.to_string(),
            uuid: p.printer.uuid,
            fingerprint: p.printer.fingerprint.to_string(),
            model: p.model,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Profile {
    #[default]
    Document,
    Photo,
    Receipt,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    revision: u64,
    pub printer: Option<Paired>,
    /// The printer before the last "Disconnect", see [`Settings::replaced`]
    former: Option<Paired>,
    /// `None` follows Windows
    pub language: Option<String>,
    pub text_language: Option<String>,
    /// Target folder for files, `None` is Documents\Scans
    pub folder: Option<PathBuf>,
    pub panel_button: bool,
    /// Name on the printer's display, `None` is the computer name
    pub pc_name: Option<String>,
    pub warnings: bool,
    /// Look for a new version once a day
    pub updates: bool,
    pub profile: Profile,
    pub dpi: u32,
    pub colour: bool,
    pub searchable: bool,
    /// New scans are straightened and cut to the size of the object
    pub straighten: bool,
    pub crop: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            revision: 0,
            printer: None,
            former: None,
            language: None,
            text_language: None,
            folder: None,
            panel_button: false,
            pc_name: None,
            warnings: true,
            updates: true,
            profile: Profile::Document,
            dpi: 300,
            colour: true,
            searchable: true,
            straighten: true,
            crop: true,
        }
    }
}

fn file() -> PathBuf {
    data_folder().join("settings.json")
}

/// The state after the last change, for the case that the file gets damaged
fn backup(path: &Path) -> PathBuf {
    path.with_extension("backup.json")
}

const MAX_SETTINGS: u64 = 256 << 10;

fn parse(bytes: &[u8]) -> Option<Settings> {
    // A list would be read as settings without names
    let v: Value = serde_json::from_slice(bytes).ok().filter(Value::is_object)?;
    Settings::deserialize(v).ok()
}

/// Names and values of a file. If its end is missing, those before the damage.
fn values(bytes: &[u8]) -> Option<serde_json::Map<String, Value>> {
    let object = |b: &[u8]| match serde_json::from_slice(b) {
        Ok(Value::Object(o)) => Some(o),
        _ => None,
    };
    object(bytes).or_else(|| {
        let commas = bytes.iter().enumerate().rev().filter(|(_, b)| **b == b',');
        commas
            .take(64)
            .map(|(n, _)| bytes.get(..n).unwrap_or_default())
            .find_map(|head| {
                // The end may be missing inside of the printer
                object(&[head, b"}"].concat()).or_else(|| object(&[head, b"}}"].concat()))
            })
    })
}

/// Takes over every value of a damaged file that makes sense on its own. The others come from the backup, and
/// from the defaults if there is none. One bad value must not cost the pairing.
fn recover(damaged: &[u8], backup: Option<&[u8]>) -> Settings {
    let mut good = serde_json::to_value(Settings::default()).unwrap_or_default();
    for (name, value) in [backup.and_then(values), values(damaged)]
        .into_iter()
        .flatten()
        .flatten()
    {
        let mut take = |path: &[&str], value: Value| {
            let mut next = good.clone();
            let place = path.iter().try_fold(&mut next, |v, key| match v {
                Value::Object(o) => Some(o.entry(*key).or_insert(Value::Null)),
                _ => None,
            });
            let Some(place) = place else { return false };
            *place = value;
            let fits = Settings::deserialize(&next).is_ok();
            if fits {
                good = next;
            }
            fits
        };
        if !take(&[&name], value.clone())
            && let Value::Object(parts) = value
        {
            for (part, value) in parts {
                take(&[&name, &part], value);
            }
        }
    }
    Settings::deserialize(good).unwrap_or_default()
}

/// `true` once after a damaged file was repaired, no matter by which process, so that the user learns of it.
/// The damaged file itself stays.
pub fn was_repaired() -> bool {
    let old = file().with_extension("damaged.json");
    old.exists() && std::fs::rename(&old, old.with_extension("old.json")).is_ok()
}

impl Settings {
    /// The settings, and whether the file was damaged. A file that cannot be read at all is an error: nobody may
    /// take that for "no printer".
    fn read(path: &Path) -> document::Result<(Self, bool)> {
        match document::files::read_limited(path, MAX_SETTINGS) {
            Ok(bytes) => Ok(parse(&bytes).map_or_else(
                || {
                    (
                        recover(
                            &bytes,
                            document::files::read_limited(&backup(path), MAX_SETTINGS)
                                .ok()
                                .as_deref(),
                        ),
                        true,
                    )
                },
                |s| (s, false),
            )),
            Err(document::Error::NotFound) => Ok((Self::default(), false)),
            Err(e) => Err(e),
        }
    }

    /// Reads the settings and repairs a damaged file.
    pub fn try_load() -> document::Result<Self> {
        Self::load_at(&file())
    }

    fn load_at(path: &Path) -> document::Result<Self> {
        let (s, damaged) = Self::read(path)?;
        if !damaged {
            return Ok(s);
        }
        // Under the lock, because the other processes find the damaged file at the same time
        match Self::modify(path, |_, damaged| Ok(damaged)) {
            Ok(_) => Self::read(path).map(|r| r.0),
            Err(e) => {
                log(&format!("repairing settings: {e}"));
                Ok(s)
            }
        }
    }

    /// The settings for background work. If the file cannot be read, the state this process knew before stays valid,
    /// at the start that of the backup.
    pub fn load() -> Self {
        static LAST: Mutex<Option<Settings>> = Mutex::new(None);
        let mut last = LAST.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        match Self::try_load() {
            Ok(s) => last.insert(s).clone(),
            Err(e) => {
                log(&format!("settings: {e}"));
                last.clone()
                    .or_else(|| parse(&document::files::read_limited(&backup(&file()), MAX_SETTINGS).ok()?))
                    .unwrap_or_default()
            }
        }
    }

    /// Changes the file while no other process does. `change` also learns whether the file was damaged and returns
    /// whether there is something to save.
    fn modify(path: &Path, change: impl FnOnce(&mut Self, bool) -> document::Result<bool>) -> document::Result<bool> {
        let guard = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path.with_extension("lock"))?;
        guard.lock()?;
        let (mut current, damaged) = Self::read(path)?;
        if !change(&mut current, damaged)? {
            return Ok(false);
        }
        let bytes = serde_json::to_vec_pretty(&current).map_err(|e| document::Error::System(e.to_string()))?;
        if bytes.len() as u64 > MAX_SETTINGS {
            return Err(document::Error::TooLarge);
        }
        if damaged {
            log("settings were damaged and have been repaired");
            std::fs::copy(path, path.with_extension("damaged.json"))?;
        }
        document::files::replace(path, &bytes)?;
        if let Err(e) = document::files::replace(&backup(path), &bytes) {
            log(&format!("backup of the settings: {e}"));
        }
        Ok(true)
    }

    /// Forgets the printer, except for what it takes to recognise it. Nothing is left for the panel button to do.
    pub fn disconnect(&mut self) {
        self.former = self.printer.take().or(self.former.take());
        self.panel_button = false;
    }

    /// The former printer, if this device has another certificate. Then the printer was reset, it is a new one, or another
    /// device takes its place. Address and identifier do not matter, an impostor can invent both.
    pub fn replaced(&self, new: &Paired) -> Option<&Paired> {
        self.printer
            .as_ref()
            .or(self.former.as_ref())
            .filter(|old| old.fingerprint != new.fingerprint)
    }

    pub fn update_address(p: &Printer) -> document::Result<bool> {
        Self::modify(&file(), |s, _| {
            let Some(old) = s
                .printer
                .as_mut()
                .filter(|o| o.uuid == p.uuid && o.fingerprint == p.fingerprint.to_string())
            else {
                return Ok(false);
            };
            if old.ip == p.ip.to_string() {
                return Ok(false);
            }
            old.ip = p.ip.to_string();
            Ok(true)
        })
    }

    pub fn save(&mut self) -> document::Result<()> {
        self.save_at(&file())
    }
    fn save_at(&mut self, path: &Path) -> document::Result<()> {
        let mut next = self.clone();
        Self::modify(path, |current, damaged| {
            // What this process knows is better than a damaged file, unless the backup is newer
            let known = current.revision == next.revision || damaged && current.revision < next.revision;
            if !known {
                return Err(document::Error::InUse);
            }
            if let (Some(a), Some(b)) = (&mut next.printer, &current.printer)
                && a.uuid == b.uuid
                && a.fingerprint == b.fingerprint
            {
                a.ip.clone_from(&b.ip);
            }
            next.revision = next.revision.wrapping_add(1);
            current.clone_from(&next);
            Ok(true)
        })?;
        *self = next;
        Ok(())
    }

    pub fn target(&self) -> PathBuf {
        self.folder
            .clone()
            .unwrap_or_else(|| crate::shell::documents().join("Scans"))
    }

    pub fn name(&self) -> String {
        self.pc_name
            .clone()
            .filter(|n| !n.trim().is_empty())
            .or_else(|| std::env::var("COMPUTERNAME").ok())
            .unwrap_or_else(|| "Me.Scan".into())
    }
}

pub fn sessions() -> document::Result<document::session::Store> {
    document::session::Store::new(data_folder().join("sessions"))
}

/// Only times, states and error kinds, never document names or content. Starts over at 256 KB.
pub fn log(text: &str) {
    use std::io::Write;
    // Tests must not write into the log of an installed app
    if cfg!(test) {
        return;
    }
    let path = data_folder().join("log.txt");
    rotate(&path);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{} {text}", document::session::now());
    }
}

fn rotate(path: &Path) {
    if std::fs::metadata(path).is_ok_and(|m| m.len() > 256 * 1024) {
        let _ = std::fs::rename(path, path.with_extension("old.txt"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn concurrent_settings_and_invalid_input() {
        let folder = folder("settings");
        let path = folder.join("settings.json");
        let mut state = Settings {
            printer: Some(Paired {
                ip: "192.0.2.1".into(),
                model: "test".into(),
                uuid: "id".into(),
                fingerprint: "pin".into(),
            }),
            ..Default::default()
        };
        state.save_at(&path).unwrap();
        let mut stale = state.clone();
        Settings::modify(&path, |s, _| {
            s.printer.as_mut().unwrap().ip = "192.0.2.2".into();
            Ok(true)
        })
        .unwrap();
        state.dpi = 600;
        state.save_at(&path).unwrap();
        assert_eq!(Settings::load_at(&path).unwrap().printer.unwrap().ip, "192.0.2.2");
        assert!(stale.save_at(&path).is_err());
        std::fs::remove_dir_all(folder).unwrap();
    }

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("mescan-{name}-{}", std::process::id()));
        std::fs::create_dir(&folder).unwrap();
        folder
    }

    fn paired() -> Settings {
        Settings {
            printer: Some(Paired {
                ip: "192.0.2.1".into(),
                model: "test".into(),
                uuid: "id".into(),
                fingerprint: "pin".into(),
            }),
            panel_button: true,
            dpi: 600,
            ..Default::default()
        }
    }

    #[test]
    fn oversized_settings_are_never_replaced_by_defaults() {
        let folder = folder("oversized-settings");
        let path = folder.join("settings.json");
        std::fs::File::create(&path).unwrap().set_len(MAX_SETTINGS + 1).unwrap();
        assert_eq!(Settings::load_at(&path), Err(document::Error::TooLarge));
        assert_eq!(paired().save_at(&path), Err(document::Error::TooLarge));
        assert_eq!(std::fs::metadata(path).unwrap().len(), MAX_SETTINGS + 1);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_new_certificate_at_the_former_printer_is_noticed() {
        let mut s = paired();
        let old = s.printer.clone().unwrap();
        assert_eq!(s.replaced(&old), None);
        let changed = Paired {
            fingerprint: "changed".into(),
            ..old.clone()
        };
        assert_eq!(s.replaced(&changed), Some(&old));
        s.disconnect();
        assert!(s.printer.is_none() && !s.panel_button);
        // A second click changes nothing, and the pin survives in the file
        s.disconnect();
        let s: Settings = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        let new = |ip: &str, uuid: &str, fingerprint: &str| Paired {
            ip: ip.into(),
            uuid: uuid.into(),
            fingerprint: fingerprint.into(),
            ..old.clone()
        };
        assert_eq!(s.replaced(&new("192.0.2.7", "id", "pin")), None, "only a new address");
        assert_eq!(s.replaced(&new("192.0.2.7", "id", "other")), Some(&old));
        assert_eq!(s.replaced(&new("192.0.2.1", "another", "other")), Some(&old));
        assert_eq!(s.replaced(&new("192.0.2.7", "another", "other")), Some(&old));
        assert_eq!(new("", "", &"3f".repeat(32)).code(), "3F3F 3F3F 3F3F 3F3F");
    }

    #[test]
    fn a_bad_value_costs_only_itself() {
        let text = br#"{"revision":7,"printer":{"ip":"192.0.2.9","uuid":"id","fingerprint":"pin","model":5},
            "dpi":"many","profile":"Hologram","warnings":false,"panel_button":true}"#;
        let mut old = paired();
        old.profile = Profile::Photo;
        let s = recover(text, Some(&serde_json::to_vec(&old).unwrap()));
        let p = s.printer.unwrap();
        assert_eq!((p.ip.as_str(), p.model.as_str()), ("192.0.2.9", "test"));
        assert_eq!((s.dpi, s.profile, s.warnings), (600, Profile::Photo, false));
        assert!(s.panel_button && s.revision == 7);
        let s = recover(text, None);
        assert_eq!((s.dpi, s.profile, s.warnings), (300, Profile::Document, false));
    }

    #[test]
    fn a_missing_end_costs_only_the_end() {
        let text = serde_json::to_vec_pretty(&paired()).unwrap();
        let end = |word: &str| String::from_utf8_lossy(&text).find(word).unwrap();
        let s = recover(&text[..end("\"dpi\"") + 8], None);
        assert_eq!(s, Settings { dpi: 300, ..paired() });
        // Without its fingerprint the printer cannot be used, but the rest of the file can
        let s = recover(&text[..end("\"fingerprint\"")], None);
        assert_eq!(s.printer, None);
    }

    #[test]
    fn a_damaged_file_is_repaired_and_kept() {
        let folder = folder("damaged");
        let path = folder.join("settings.json");
        let mut window = paired();
        window.save_at(&path).unwrap();
        for damage in [&b"{ \"printer\":"[..], b"", b"\0\0\0\0", b"[]"] {
            std::fs::write(&path, damage).unwrap();
            let s = Settings::load_at(&path).unwrap();
            assert!(s.printer.is_some() && s.panel_button);
            assert_eq!(std::fs::read(path.with_extension("damaged.json")).unwrap(), damage);
            assert!(parse(&std::fs::read(&path).unwrap()).is_some());
        }
        // The open window may save as well, even without a backup
        std::fs::remove_file(backup(&path)).unwrap();
        std::fs::write(&path, b"{").unwrap();
        window.dpi = 200;
        window.save_at(&path).unwrap();
        let s = Settings::load_at(&path).unwrap();
        assert!(s.printer.is_some() && s.dpi == 200);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn an_unreadable_file_is_not_an_empty_one() {
        let folder = folder("unreadable");
        let path = folder.join("settings.json");
        // Reading a folder fails like a file without access
        std::fs::create_dir(&path).unwrap();
        assert!(Settings::load_at(&path).is_err());
        assert!(paired().save_at(&path).is_err());
        std::fs::remove_dir_all(folder).unwrap();
    }
}
