//! Writing files so that an interruption never leaves a half-written or overwritten one behind.
use crate::Result;
use std::{
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

/// Beginning of the names of files that are not finished yet
const STAGED: &str = "~mescan-";

/// Whether this is the name of a file that was being written when the app or the PC stopped
pub(crate) fn is_staged(name: &str) -> bool {
    let number = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
    name.strip_prefix(STAGED)
        .and_then(|n| n.strip_suffix(".part"))
        .and_then(|n| n.split_once('-'))
        .is_some_and(|(a, b)| number(a) && number(b))
}

/// Check the open file and bound the read itself, including when a file grows.
pub fn read_limited(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let file = File::open(path)?;
    let size = file.metadata()?.len();
    if size > limit {
        return Err(crate::Error::TooLarge);
    }
    let mut data = Vec::with_capacity(size as usize);
    file.take(limit.saturating_add(1)).read_to_end(&mut data)?;
    if data.len() as u64 > limit {
        return Err(crate::Error::TooLarge);
    }
    Ok(data)
}

// Only clean up a file we created ourselves. Never infer ownership from a name.
struct Pending(PathBuf, bool);
impl Drop for Pending {
    fn drop(&mut self) {
        if self.1 {
            let _ = fs::remove_file(&self.0);
        }
    }
}

fn stage(folder: &Path, data: &[u8]) -> Result<Pending> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    for _ in 0..1024 {
        let path = folder.join(format!(
            "{STAGED}{}-{}.part",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut f = match File::create_new(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        };
        let pending = Pending(path, true);
        f.write_all(data)?;
        f.sync_all()?;
        return Ok(pending);
    }
    Err(std::io::Error::from(ErrorKind::AlreadyExists).into())
}

/// Removes files that were never finished, for example because the power went. They contain documents without a name, and
/// nobody would look for them. Another program or PC may be writing to the same folder, so only old ones go.
pub fn tidy(folder: &Path) {
    const OLD: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);
    for e in fs::read_dir(folder).into_iter().flatten().flatten() {
        let ours = e.file_name().to_str().is_some_and(is_staged);
        let old = || {
            let m = e.metadata().ok()?;
            Some(m.is_file() && m.modified().ok()?.elapsed().ok()? > OLD)
        };
        if ours && old() == Some(true) {
            // Fails while somebody has the file open
            let alone = OpenOptions::new().write(true).share_mode(0).open(e.path());
            if alone.map(drop).is_ok() {
                let _ = fs::remove_file(e.path());
            }
        }
    }
}

/// Replaces a file in one step after flushing the staged content.
pub fn replace(path: &Path, data: &[u8]) -> Result<()> {
    let mut tmp = stage(path.parent().ok_or(crate::Error::NoAccess)?, data)?;
    fs::rename(&tmp.0, path)?;
    tmp.1 = false;
    Ok(())
}

/// Path for Windows itself, with the prefix that allows more than 260 characters. The standard library does the same.
fn wide(path: &Path) -> std::io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    let text = |t: &str| t.encode_utf16().collect::<Vec<u16>>();
    let full: Vec<u16> = std::path::absolute(path)?.as_os_str().encode_wide().collect();
    let (prefix, rest) = if full.starts_with(&text(r"\\?\")) || full.starts_with(&text(r"\\.\")) {
        ("", full.as_slice())
    } else if let Some(share) = full.strip_prefix(text(r"\\").as_slice()) {
        (r"\\?\UNC\", share)
    } else {
        (r"\\?\", full.as_slice())
    };
    Ok(prefix.encode_utf16().chain(rest.iter().copied()).chain([0]).collect())
}

/// Gives a finished file its name and waits until that is on the disk as well. Fails if the name is taken, while the
/// rename of the standard library replaces the other file.
pub(crate) fn publish(tmp: &Path, path: &Path) -> std::io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW};
    let (a, b) = (wide(tmp)?, wide(path)?);
    // SAFETY: both UTF-16 paths are terminated and live through the call.
    if unsafe { MoveFileExW(a.as_ptr(), b.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Publish an immutable original under exactly its manifest ID or fail.
pub(crate) fn original(path: &Path, data: &[u8]) -> Result<()> {
    let mut tmp = stage(path.parent().ok_or(crate::Error::NoAccess)?, data)?;
    publish(&tmp.0, path)?;
    tmp.1 = false;
    Ok(())
}

/// Saves under the wished name. If it is taken, a number is added; existing files are never overwritten.
pub fn save_unique(folder: &Path, stem: &str, extension: &str, data: &[u8]) -> Result<PathBuf> {
    if extension.is_empty() || !extension.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(crate::Error::NoAccess);
    }
    let stem = clean_name(stem);
    fs::create_dir_all(folder)?;
    let mut tmp = stage(folder, data)?;
    for n in 1..10_000 {
        let name = if n == 1 {
            format!("{stem}.{extension}")
        } else {
            format!("{stem} ({n}).{extension}")
        };
        let path = folder.join(name);
        match publish(&tmp.0, &path) {
            Ok(()) => {
                tmp.1 = false;
                return Ok(path);
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Err(std::io::Error::from(ErrorKind::AlreadyExists).into())
}

/// Makes any text usable as a file name: no path, no reserved names, limited length.
pub fn clean_name(text: &str) -> String {
    let mut s: String = text
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => ' ',
            c if c.is_control() => ' ',
            // Invisible marks that could disguise the real name
            '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}' => ' ',
            c => c,
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let mut units = 0;
    s = s
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= 120
        })
        .collect();
    let s = s.trim_matches([' ', '.', '~']).to_owned();
    let device = s.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let reserved = matches!(
        device.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$"
    ) || device
        .strip_prefix("COM")
        .or(device.strip_prefix("LPT"))
        .is_some_and(|n| {
            n.chars().count() == 1
                && n.chars()
                    .all(|c| c.is_ascii_digit() || "\u{b9}\u{b2}\u{b3}".contains(c))
        });
    match (s.is_empty(), reserved) {
        (true, _) => "Scan".into(),
        (_, true) => format!("Scan {s}"),
        _ => s,
    }
}

/// Bytes still free for this user on the drive that holds the folder.
pub fn free_space(folder: &Path) -> Option<u64> {
    let path = wide(folder).ok()?;
    let mut free = 0u64;
    // SAFETY: `path` ends with a zero, `free` is valid for writing.
    let ok = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
            path.as_ptr(),
            &raw mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(free)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_limits_and_extensions_are_checked() {
        let d = std::env::temp_dir().join(format!("mescan-size-{}", std::process::id()));
        for extension in ["", "pdf:stream", "../x", "pdf\\x", "x.exe"] {
            assert_eq!(save_unique(&d, "test", extension, b""), Err(crate::Error::NoAccess));
        }
        let path = save_unique(&d, "test", "jpg", b"01234").unwrap();
        assert_eq!(read_limited(&path, 4), Err(crate::Error::TooLarge));
        assert_eq!(read_limited(&path, 5).unwrap(), b"01234");
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn malicious_names_stay_harmless() {
        for bad in [
            "",
            ".",
            "..",
            "../../x",
            r"..\..\x",
            r"C:\Windows\x",
            "CON",
            "con.txt",
            "NUL",
            "COM1",
            "lpt9.pdf",
            "aux ",
            "a:b",
            "a\0b",
            "a\nb",
            "a\u{202e}fdp.exe",
            "...",
            "   ",
            "a/b",
            "a|b",
            "a?b*c",
            "\"x\"",
            "<x>",
            "~x",
            "x. ",
            "COM\u{b9}",
            "CLOCK$",
            "\u{feff}",
            "\u{200b}\u{200b}",
            &"x".repeat(5000),
            &"\u{1f600}".repeat(500),
        ] {
            let n = clean_name(bad);
            assert!(!n.is_empty() && n.encode_utf16().count() <= 125, "{bad:?}");
            assert!(
                !n.contains(['/', '\\', ':', '\0', '\n', '|', '?', '*', '"', '<', '>', '\u{202e}']),
                "{n:?}"
            );
            assert!(!n.ends_with(['.', ' ']) && !n.starts_with(['.', '~']), "{n:?}");
        }
        assert_eq!(clean_name("Rechnung 2026-12-29"), "Rechnung 2026-12-29");
        assert_eq!(clean_name("con"), "Scan con");
    }

    #[test]
    fn only_old_rests_of_our_own_are_removed() {
        let d = std::env::temp_dir().join(format!("mescan-tidy-{}", std::process::id()));
        fs::create_dir(&d).unwrap();
        let hours = |n: u64| std::time::SystemTime::now() - std::time::Duration::from_secs(n * 3600);
        let file = |name: &str, age: u64| {
            let f = File::create(d.join(name)).unwrap();
            f.set_modified(hours(age)).unwrap();
        };
        file("~mescan-12-3.part", 48);
        file("~mescan-12-4.part", 1);
        file("~mescan-12-5.part", 48);
        for other in [
            "~mescan-x-3.part",
            "~mescan-12.part",
            "mescan-12-3.part",
            "~mescan-1-2.pdf",
            "a.part",
        ] {
            file(other, 48);
        }
        let busy = File::open(d.join("~mescan-12-5.part")).unwrap();
        tidy(&d);
        assert!(!d.join("~mescan-12-3.part").exists());
        assert_eq!(fs::read_dir(&d).unwrap().count(), 7);
        drop(busy);
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn long_paths_work() {
        let base = std::env::temp_dir().join(format!("mescan-long-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let mut d = base.clone();
        while d.as_os_str().len() < 200 {
            d.push("Documents of a company with a long name");
        }
        let path = save_unique(&d, &"n".repeat(120), "pdf", b"1").unwrap();
        assert!(path.as_os_str().len() > 300);
        assert_eq!(fs::read(&path).unwrap(), b"1");
        assert_ne!(save_unique(&d, &"n".repeat(120), "pdf", b"2").unwrap(), path);
        assert!(free_space(&d).is_some());
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn existing_files_are_never_overwritten() {
        let d = std::env::temp_dir().join(format!("mescan-files-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let a = save_unique(&d, "x", "pdf", b"1").unwrap();
        let b = save_unique(&d, "x", "pdf", b"2").unwrap();
        assert_ne!(a, b);
        assert_eq!(
            (fs::read(a).unwrap(), fs::read(b).unwrap()),
            (b"1".to_vec(), b"2".to_vec())
        );
        assert_eq!(fs::read_dir(&d).unwrap().count(), 2);
        fs::remove_dir_all(d).unwrap();
    }
}
