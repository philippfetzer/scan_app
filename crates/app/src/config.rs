//! Settings and folders. Contains no document names.
use printer::{Ports, Printer};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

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

impl Settings {
    fn read(path: &Path) -> document::Result<Self> {
        match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| document::Error::NoAccess),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn load() -> Self {
        Self::read(&file()).unwrap_or_else(|e| {
            log(&format!("settings: {e}"));
            Self::default()
        })
    }

    fn modify(path: &Path, change: impl FnOnce(&mut Self) -> document::Result<bool>) -> document::Result<bool> {
        let guard = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path.with_extension("lock"))?;
        guard.lock()?;
        let mut current = Self::read(path)?;
        if !change(&mut current)? {
            return Ok(false);
        }
        let bytes = serde_json::to_vec_pretty(&current).map_err(|e| document::Error::System(e.to_string()))?;
        document::files::replace(path, &bytes)?;
        Ok(true)
    }

    pub fn update_address(p: &Printer) -> document::Result<bool> {
        Self::modify(&file(), |s| {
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
        Self::modify(path, |current| {
            if current.revision != next.revision {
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
        let folder = std::env::temp_dir().join(format!("mescan-settings-{}", std::process::id()));
        std::fs::create_dir(&folder).unwrap();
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
        Settings::modify(&path, |s| {
            s.printer.as_mut().unwrap().ip = "192.0.2.2".into();
            Ok(true)
        })
        .unwrap();
        state.dpi = 600;
        state.save_at(&path).unwrap();
        assert_eq!(Settings::read(&path).unwrap().printer.unwrap().ip, "192.0.2.2");
        assert!(stale.save_at(&path).is_err());
        std::fs::write(&path, b"{").unwrap();
        assert!(state.save_at(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"{");
        std::fs::remove_dir_all(folder).unwrap();
    }
}
