//! Every step in a temporary folder, without administrator rights.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
use setup::{archive, install, windows_parts as system};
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

fn files(folder: &Path) -> Vec<String> {
    let all = fs::read_dir(folder).unwrap();
    all.map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect()
}

/// A folder as 1.0.0 leaves it, without a list of its files
fn first_release(folder: &Path) {
    for name in include_str!("../src/names-1.0.0.txt").lines() {
        let path = folder.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, format!("{name} 1.0.0")).unwrap();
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
    install::remove(&t, true, SHORT).unwrap();
    assert_eq!(files(&t), ["uninstall.exe"]);
    install::remove(&t, false, SHORT).unwrap();
    assert!(!t.exists());
}

#[test]
fn a_running_app_keeps_its_version() {
    let f = Folder::new("busy");
    let t = f.target();
    install::install(&t, &archive::sample("1"), SHORT).unwrap();
    // A program without a window cannot be asked to close
    let program = t.join("work.exe");
    fs::copy(system::system_folder().join("ping.exe"), &program).unwrap();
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
fn the_first_release_is_repaired_and_updated() {
    let f = Folder::new("first");
    let (t, old) = (f.target(), f.0.join("Me.Scan.old"));
    first_release(&old);
    let wrong = vec![("same".to_owned(), vec![1]), ("same".to_owned(), vec![2])];
    assert!(install::install(&t, &wrong, SHORT).is_err());
    assert!(version(&t) == "1.0.0" && alone(&f));
    fs::write(t.join("letter.txt"), "mine").unwrap();
    install::install(&t, &archive::sample("2"), SHORT).unwrap();
    assert!(version(&t) == "2" && alone(&f));
    assert!(t.join("letter.txt").exists() && !t.join("SessionHandleIPCProxyStub.dll").exists());
}

#[test]
fn half_folders_never_block_an_installation() {
    for (n, (kind, rest)) in [
        ("Me.Scan", "uninstall.exe"),
        ("Me.Scan", "installed.txt"),
        ("Me.Scan.old", "Microsoft.UI.Xaml.Controls.dll"),
        ("Me.Scan.old", "installed.txt"),
        ("Me.Scan.new", r"de-DE\Microsoft.ui.xaml.dll.mui"),
    ]
    .into_iter()
    .enumerate()
    {
        let f = Folder::new(&format!("half-{n}"));
        let path = f.0.join(kind).join(rest);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "mescan.exe").unwrap();
        install::install(&f.target(), &archive::sample("2"), SHORT).unwrap();
        assert!(version(&f.target()) == "2" && alone(&f), "{kind} {rest}");
    }
}

#[test]
fn removing_leaves_no_folder_behind() {
    let f = Folder::new("clean");
    let t = f.target();
    install::install(&t, &archive::sample("1"), SHORT).unwrap();
    for kind in ["old", "new"] {
        let half = f.0.join(format!("Me.Scan.{kind}"));
        fs::create_dir(&half).unwrap();
        fs::write(half.join("Microsoft.ui.xaml.dll"), "half").unwrap();
    }
    install::remove(&t, false, SHORT).unwrap();
    assert_eq!(fs::read_dir(&f.0).unwrap().count(), 0);
}

#[test]
fn an_open_folder_does_not_stop_the_removal() {
    let f = Folder::new("open");
    let t = f.target();
    install::install(&t, &archive::sample("1"), SHORT).unwrap();
    // A console in this folder
    let mut console = std::process::Command::new("cmd")
        .args(["/d", "/k"])
        .current_dir(&t)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let r = install::remove(&t, false, SHORT);
    let left = fs::read_dir(&t).map(Iterator::count);
    console.kill().unwrap();
    console.wait().unwrap();
    r.unwrap();
    assert_eq!(left.unwrap(), 0, "the folder is in use, but empty");
    // The next installation takes it over
    install::install(&t, &archive::sample("2"), SHORT).unwrap();
    assert!(version(&t) == "2" && alone(&f));
}

#[test]
fn foreign_files_stay() {
    let f = Folder::new("letters");
    let (t, old) = (f.target(), f.0.join("Me.Scan.old"));
    install::install(&t, &archive::sample("1"), SHORT).unwrap();
    // One of our folders, a folder of its own and one that an interrupted update left in the old version
    first_release(&old);
    for path in [
        t.join(r"de-DE\letter.txt"),
        t.join(r"mine\letter.txt"),
        old.join("letter.txt"),
    ] {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "mine").unwrap();
    }
    let all_there = || {
        ["letter.txt", r"de-DE\letter.txt", r"mine\letter.txt"]
            .iter()
            .all(|n| fs::read_to_string(t.join(n)).is_ok_and(|s| s == "mine"))
    };
    install::install(&t, &archive::sample("2"), SHORT).unwrap();
    assert!(version(&t) == "2" && alone(&f) && all_there());
    install::remove(&t, false, SHORT).unwrap();
    assert!(all_there());
    assert_eq!(files(&t).len(), 3, "only the foreign files");
    // The message names the folder
    let e = install::install(&t, &archive::sample("2"), SHORT).unwrap_err();
    assert!(e.kind() == ErrorKind::AlreadyExists && e.to_string() == t.display().to_string());
}

#[test]
fn a_link_is_never_followed() {
    let f = Folder::new("link");
    let (t, outside) = (f.target(), f.0.join("outside"));
    fs::create_dir_all(outside.join("Assets")).unwrap();
    fs::write(outside.join(r"Assets\map.html"), "mine").unwrap();
    install::install(&t, &archive::sample("1"), SHORT).unwrap();
    let ok = std::process::Command::new("cmd")
        .args(["/d", "/c", "mklink", "/j"])
        .args([&t.join("Microsoft.UI.Xaml"), &outside])
        .stdout(std::process::Stdio::null())
        .status();
    assert!(ok.unwrap().success());
    install::install(&t, &archive::sample("2"), SHORT).unwrap();
    install::remove(&t, false, SHORT).unwrap();
    assert!(outside.join(r"Assets\map.html").exists());
}

#[test]
fn the_remover_disappears_after_it_has_ended() {
    let f = Folder::new("later");
    let t = f.target();
    fs::create_dir(&t).unwrap();
    let program = t.join("uninstall.exe");
    fs::copy(system::system_folder().join("ping.exe"), &program).unwrap();
    let mut p = std::process::Command::new(&program)
        .args(["-n", "3", "127.0.0.1"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    system::remove_folder_later(&t);
    p.wait().unwrap();
    for _ in 0..100 {
        if !t.exists() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("the folder is still there");
}

#[test]
fn only_one_installation_at_a_time() {
    let f = Folder::new("claim");
    let claim = system::claim(&f.target()).unwrap();
    assert!(claim.is_some());
    assert!(system::claim(&f.target()).unwrap().is_none());
    drop(claim);
    assert_eq!(fs::read_dir(&f.0).unwrap().count(), 0);
    assert!(system::claim(&f.target()).unwrap().is_some());
}

/// Runs again as a process of its own whose environment points to other places.
#[test]
fn environment_variables_change_no_path() {
    let paths = || format!("{:?} {:?}", system::program_files().unwrap(), system::system_folder());
    if let Ok(expected) = std::env::var("MESCAN_EXPECTED_PATHS") {
        assert_eq!(paths(), expected);
        return;
    }
    let mut c = std::process::Command::new(std::env::current_exe().unwrap());
    c.args(["--exact", "environment_variables_change_no_path"])
        .env("MESCAN_EXPECTED_PATHS", paths());
    for name in ["SystemRoot", "windir", "ProgramFiles", "ProgramW6432", "ProgramData"] {
        c.env(name, r"C:\elsewhere");
    }
    assert!(c.output().unwrap().status.success());
}

#[test]
fn versions_are_compared_as_numbers() {
    use setup::is_older;
    assert!(is_older("1.9.0", "1.10.0") && is_older("1.0.0", "2.0.0"));
    assert!(!is_older("1.0.0", "1.0.0") && !is_older("2.0.0", "1.9.9") && !is_older("1.0.0", "unknown"));
}

#[test]
fn foreign_folders_stay_untouched() {
    let f = Folder::new("foreign");
    let t = f.target();
    fs::create_dir(&t).unwrap();
    fs::write(t.join("letter.txt"), "mine").unwrap();
    assert!(install::install(&t, &archive::sample("1"), SHORT).is_err());
    assert!(install::remove(&t, false, SHORT).is_err());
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

/// The app starts in its own folder and hands that on to the installer. Windows does not rename a folder in use.
#[test]
fn an_update_works_from_inside_the_program_folder() {
    let f = Folder::new("inside");
    let target = f.target();
    first_release(&target);
    let before = std::env::current_dir().unwrap();
    std::env::set_current_dir(&target).unwrap();
    let new = [("mescan.exe".to_owned(), b"new".to_vec())];
    let r = install::install(&target, &new, Duration::ZERO);
    let _ = std::env::set_current_dir(before);
    r.unwrap();
    assert_eq!(fs::read(target.join("mescan.exe")).unwrap(), b"new");
}
