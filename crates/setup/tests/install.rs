//! Every step in a temporary folder, without administrator rights.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
use setup::{archive, install};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    time::Duration,
};

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let p = std::env::temp_dir().join(format!("mescan-setup-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir(&p).unwrap();
        Self(
            fs::canonicalize(p)
                .unwrap()
                .to_string_lossy()
                .trim_start_matches(r"\\?\")
                .into(),
        )
    }
    fn target(&self) -> PathBuf {
        self.0.join("Me.Scan")
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const SHORT: Duration = Duration::from_millis(100);

fn version(target: &Path) -> String {
    let t = fs::read_to_string(target.join("mescan.exe")).unwrap();
    t.split_once(' ').unwrap().1.into()
}

fn alone(f: &Folder) -> bool {
    fs::read_dir(&f.0).unwrap().count() == 1
}

#[test]
fn install_update_and_remove() {
    let f = Folder::new("all");
    let t = f.target();
    for v in ["1", "2"] {
        let packed = archive::pack(&archive::sample(v)).unwrap();
        install::install(&t, &archive::unpack(&packed).unwrap(), SHORT).unwrap();
        assert_eq!(version(&t), v);
        assert!(t.join(r"de-DE\Microsoft.ui.xaml.dll.mui").exists() && alone(&f));
    }
    install::remove(&t, Some(&t.join("uninstall.exe")), SHORT).unwrap();
    assert_eq!(fs::read_dir(&t).unwrap().count(), 1);
    fs::write(t.join("mescan.exe"), "").unwrap();
    install::remove(&t, None, SHORT).unwrap();
    assert!(!t.exists());
}

#[test]
fn a_running_app_keeps_its_version() {
    let f = Folder::new("busy");
    let t = f.target();
    install::install(&t, &archive::sample("1"), SHORT).unwrap();
    // A program without a window cannot be asked to close
    let program = t.join("work.exe");
    fs::copy(setup::windows_parts::system_folder().join("ping.exe"), &program).unwrap();
    let mut p = std::process::Command::new(&program)
        .args(["-n", "60", "127.0.0.1"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let r = install::install(&t, &archive::sample("2"), SHORT);
    p.kill().unwrap();
    p.wait().unwrap();
    assert_eq!(r.unwrap_err().kind(), ErrorKind::ResourceBusy);
    assert!(version(&t) == "1" && alone(&f));
}

#[test]
fn leftovers_of_a_power_failure_are_repaired() {
    let f = Folder::new("power");
    let (t, old, new) = (f.target(), f.0.join("Me.Scan.old"), f.0.join("Me.Scan.new"));
    install::install(&t, &archive::sample("1"), SHORT).unwrap();
    // Stopped between both renames: the old version is the only complete one
    fs::rename(&t, &old).unwrap();
    fs::create_dir(&new).unwrap();
    fs::write(new.join("mescan.exe"), "half").unwrap();
    // Even an installation that fails brings the old version back
    let wrong = vec![("same".to_owned(), vec![1]), ("same".to_owned(), vec![2])];
    assert!(install::install(&t, &wrong, SHORT).is_err());
    assert!(version(&t) == "1" && alone(&f));
}

#[test]
fn foreign_folders_stay_untouched() {
    let f = Folder::new("foreign");
    let t = f.target();
    fs::create_dir(&t).unwrap();
    fs::write(t.join("letter.txt"), "mine").unwrap();
    assert!(install::install(&t, &archive::sample("1"), SHORT).is_err());
    assert!(install::remove(&t, None, SHORT).is_err());
    assert_eq!(fs::read_to_string(t.join("letter.txt")).unwrap(), "mine");
}

#[test]
fn damaged_content_is_refused() {
    let good = archive::pack(&archive::sample("1")).unwrap();
    for n in [0, 7, 30, 60, good.len() - 1] {
        assert!(archive::unpack(&good[..n]).is_err(), "{n}");
        let mut d = good.clone();
        d[n] ^= 0x55;
        assert!(archive::unpack(&d).is_err(), "{n}");
    }
    for name in [r"..\evil.dll", r"C:\evil.dll", r"\evil.dll", "evil.dll:x", ""] {
        let mut files = archive::sample("1");
        files.push((name.into(), vec![1]));
        assert!(archive::pack(&files).is_err(), "{name}");
    }
    assert!(
        archive::pack(&archive::sample("1")[1..]).is_err(),
        "the program is missing"
    );
}
