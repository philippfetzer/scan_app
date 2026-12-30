//! Finds, checks and downloads new releases.
//!
//! `update.json` lists the installers of the latest release and is signed with a key that is not stored on GitHub.
//! Nothing is started before signature, size and checksum match.
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing))]
mod web;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    os::windows::{ffi::OsStringExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::{Path, PathBuf},
};

/// Every release has the same address, GitHub redirects "latest" to the newest one.
pub const RELEASES: &str = "https://github.com/philippfetzer/scan_app/releases";

/// The first key signs all releases. The second one is a spare in case the first is lost.
pub const KEYS: [&str; 2] = [
    "a7810c1217248fba7f78fcf3904ad4b10cf6b6f5212a83e9be5654763f6e885e",
    "f93039689a1499e1f3c6763f26c4daea998508cf1b71846882944e07c7a6953a",
];

const MAX_MANIFEST: u64 = 64 * 1024;
const MAX_SETUP: u64 = 200 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// No connection or no release yet. Not worth a message, the next attempt follows by itself.
    Offline,
    /// Signature, size or checksum is wrong.
    Untrusted,
    /// The file could not be stored.
    Storage,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installer {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub version: String,
    /// Day of the release in milliseconds since 1970. The first release did not state it.
    #[serde(default)]
    pub released: i64,
    /// `x64` and `arm64`
    pub files: BTreeMap<String, Installer>,
}

pub fn hex(d: &[u8]) -> String {
    d.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn unhex<const N: usize>(s: &str) -> Option<[u8; N]> {
    let s = s.trim();
    if s.len() != 2 * N || !s.is_ascii() {
        return None;
    }
    let mut out = [0; N];
    for (n, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(s.get(2 * n..2 * n + 2)?, 16).ok()?;
    }
    Some(out)
}

/// Three plain numbers. Everything else, such as a preview version, is never offered.
fn numbers(version: &str) -> Option<[u32; 3]> {
    let parts: Vec<u32> = version
        .split('.')
        .map(|p| p.bytes().all(|b| b.is_ascii_digit()).then(|| p.parse().ok()).flatten())
        .collect::<Option<_>>()?;
    parts.try_into().ok()
}

pub fn is_newer(version: &str, than: &str) -> bool {
    matches!((numbers(version), numbers(than)), (Some(a), Some(b)) if a > b)
}

/// Accepts the list only with a valid signature by one of the keys.
pub fn verify(manifest: &[u8], signature: &str, keys: &[&str]) -> Result<Manifest, Error> {
    let signature = ed25519_dalek::Signature::from_bytes(&unhex(signature).ok_or(Error::Untrusted)?);
    let trusted = keys.iter().any(|k| {
        unhex(k)
            .and_then(|k| ed25519_dalek::VerifyingKey::from_bytes(&k).ok())
            .is_some_and(|k| k.verify_strict(manifest, &signature).is_ok())
    });
    if !trusted {
        return Err(Error::Untrusted);
    }
    let m: Manifest = serde_json::from_slice(manifest).map_err(|_| Error::Untrusted)?;
    let plain = |n: &str| {
        n.ends_with(".exe")
            && n.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    };
    if numbers(&m.version).is_none() || !m.files.values().all(|f| plain(&f.name) && f.size <= MAX_SETUP) {
        return Err(Error::Untrusted);
    }
    Ok(m)
}

/// Where releases come from. Debug builds can use a test server on this PC.
pub struct Source {
    base: String,
    keys: Vec<String>,
}

impl Default for Source {
    fn default() -> Self {
        #[cfg(debug_assertions)]
        if let (Ok(base), Ok(key)) = (std::env::var("MESCAN_UPDATE_BASE"), std::env::var("MESCAN_UPDATE_KEY")) {
            return Self::new(&base, &[&key]);
        }
        Self::new(RELEASES, &KEYS)
    }
}

/// A checked installer. Nobody can change or replace the file while this exists.
pub struct Ready {
    /// Leads to the checked file itself, not through links that somebody could turn to another place
    pub path: PathBuf,
    _file: File,
}

impl Source {
    pub fn new(base: &str, keys: &[&str]) -> Self {
        Self {
            base: base.into(),
            keys: keys.iter().map(|k| (*k).to_owned()).collect(),
        }
    }

    /// The latest release if it is newer than `current`
    pub fn check(&self, current: &str) -> Result<Option<Manifest>, Error> {
        Ok(Some(self.latest()?).filter(|m| is_newer(&m.version, current)))
    }

    /// The release that GitHub calls the latest one. Its signature is checked, its age is not.
    pub fn latest(&self) -> Result<Manifest, Error> {
        let get = |name: &str| {
            let mut d = Vec::new();
            web::get(
                &format!("{}/latest/download/{name}", self.base),
                MAX_MANIFEST,
                &mut |part| {
                    d.extend_from_slice(part);
                    true
                },
            )?;
            Ok(d)
        };
        let (manifest, signature) = (get("update.json")?, get("update.json.sig")?);
        let keys: Vec<&str> = self.keys.iter().map(String::as_str).collect();
        verify(&manifest, &String::from_utf8_lossy(&signature), &keys)
    }

    /// Fetches the installer for this PC into `folder`, which must belong to the user.
    pub fn download(&self, m: &Manifest, folder: &Path) -> Result<Ready, Error> {
        let i = m.files.get(platform()).ok_or(Error::Untrusted)?;
        let _ = std::fs::remove_dir_all(folder);
        std::fs::create_dir_all(folder).map_err(|_| Error::Storage)?;
        let path = folder.join(&i.name);
        let r = self.fetch(m, i, &path);
        if r.is_err() {
            let _ = std::fs::remove_dir_all(folder);
        }
        r
    }

    fn fetch(&self, m: &Manifest, i: &Installer, path: &Path) -> Result<Ready, Error> {
        let mut file = File::create_new(path).map_err(|_| Error::Storage)?;
        let mut stored = true;
        let url = format!("{}/download/v{}/{}", self.base, m.version, i.name);
        let result = web::get(&url, i.size, &mut |part| {
            stored = file.write_all(part).is_ok();
            stored
        });
        if !stored || file.sync_all().is_err() {
            return Err(Error::Storage);
        }
        result?;
        drop(file);
        // From here on others may only read, so what is checked is also what starts
        const FILE_SHARE_READ: u32 = 1;
        let mut file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(path)
            .map_err(|_| Error::Storage)?;
        if !matches(&mut file, i).map_err(|_| Error::Storage)? {
            return Err(Error::Untrusted);
        }
        let path = real_path(&file).ok_or(Error::Storage)?;
        Ok(Ready { path, _file: file })
    }
}

/// Path of an open file without any links. Its folders cannot be renamed as long as it is open. `None` for a file on
/// another PC, where nobody knows what happens to it.
fn real_path(f: &File) -> Option<PathBuf> {
    use windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW;
    let mut b = vec![0u16; 1 << 15];
    // SAFETY: the handle is open and the buffer as long as stated.
    let n = unsafe { GetFinalPathNameByHandleW(f.as_raw_handle(), b.as_mut_ptr(), b.len() as u32, 0) };
    let path = std::ffi::OsString::from_wide(b.get(..n as usize).filter(|p| !p.is_empty())?);
    // Windows does not start programs with this prefix. Only a drive letter may follow it.
    let path = path.to_str()?.strip_prefix(r"\\?\")?;
    matches!(path.as_bytes(), [d, b':', b'\\', ..] if d.is_ascii_alphabetic()).then(|| path.into())
}

fn matches(f: &mut File, i: &Installer) -> std::io::Result<bool> {
    f.seek(SeekFrom::Start(0))?;
    let (mut hash, mut size, mut part) = (Sha256::new(), 0u64, vec![0; 1 << 16]);
    loop {
        let n = f.read(&mut part)?;
        let Some(d) = part.get(..n).filter(|d| !d.is_empty()) else {
            break;
        };
        hash.update(d);
        size += n as u64;
    }
    Ok(size == i.size && hex(&hash.finalize()) == i.sha256.to_ascii_lowercase())
}

/// Processor of the PC, not of this program: the x64 version also runs on ARM64 and then moves on to the right one.
pub fn platform() -> &'static str {
    use windows_sys::Win32::System::{
        SystemInformation::{IMAGE_FILE_MACHINE, IMAGE_FILE_MACHINE_ARM64},
        Threading::{GetCurrentProcess, IsWow64Process2},
    };
    let (mut process, mut native): (IMAGE_FILE_MACHINE, IMAGE_FILE_MACHINE) = (0, 0);
    // SAFETY: both results outlive the call.
    let ok = unsafe { IsWow64Process2(GetCurrentProcess(), &raw mut process, &raw mut native) };
    if ok != 0 && native == IMAGE_FILE_MACHINE_ARM64 || cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x64"
    }
}
