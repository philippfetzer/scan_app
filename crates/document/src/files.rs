//! Writing files so that an interruption never leaves a half-written or overwritten one behind.
use crate::Result;
use std::{
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};

/// Writes a new file and forces it to disk. Fails if the file already exists.
pub fn write_new(path: &Path, data: &[u8]) -> Result<()> {
    let mut f = OpenOptions::new().write(true).create_new(true).open(path)?;
    let r = f.write_all(data).and_then(|()| f.sync_all());
    if let Err(e) = r {
        drop(f);
        let _ = fs::remove_file(path);
        return Err(e.into());
    }
    Ok(())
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
            "~mescan-{}-{}.part",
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

/// Replaces a file in one step after flushing the staged content.
pub fn replace(path: &Path, data: &[u8]) -> Result<()> {
    let mut tmp = stage(path.parent().ok_or(crate::Error::NoAccess)?, data)?;
    fs::rename(&tmp.0, path)?;
    tmp.1 = false;
    Ok(())
}

// Windows rename replaces its destination. MoveFileW instead fails on collision.
fn publish(tmp: &Path, path: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let (a, b) = (wide(tmp), wide(path));
    // SAFETY: both UTF-16 paths are terminated and live through the call.
    if unsafe { windows_sys::Win32::Storage::FileSystem::MoveFileW(a.as_ptr(), b.as_ptr()) } == 0 {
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
    use std::os::windows::ffi::OsStrExt;
    let path: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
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
