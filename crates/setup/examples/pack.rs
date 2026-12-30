//! Builds the installer, used by `tools/package.ps1`:
//!
//! `pack <x64 or arm64> <build folder> <THIRD-PARTY.txt> <setup.exe to create>`
//! `pack runtime <x64 build folder> <arm64 build folder>` renews the list of the runtime files, see `docs/releasing.md`.
#![allow(clippy::unwrap_used, clippy::expect_used)]
use setup::{PROGRAM, REMOVER, archive, checks};
use std::path::Path;
use windows_sys::Win32::System::LibraryLoader::{BeginUpdateResourceW, EndUpdateResourceW, UpdateResourceW};

const RUNTIME: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/runtime.txt");

fn stop(text: &str) -> ! {
    eprintln!("{text}");
    std::process::exit(1)
}

fn read(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap_or_else(|e| stop(&format!("{}: {e}", path.display())))
}

/// The files of the runtime and, separately, our own program
fn collect(build: &str) -> (Vec<(String, Vec<u8>)>, Vec<u8>) {
    let build = Path::new(build);
    let files = archive::collect(build)
        .unwrap()
        .into_iter()
        .filter(|n| !n.eq_ignore_ascii_case(PROGRAM))
        .map(|n| (n.clone(), read(&build.join(&n))))
        .collect();
    (files, read(&build.join(PROGRAM)))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["runtime", x64, arm64] => {
            let list = [("arm64", arm64), ("x64", x64)].map(|(p, build)| checks::runtime_list(p, &collect(build).0));
            std::fs::write(RUNTIME, list.concat()).unwrap();
        }
        [platform @ ("x64" | "arm64"), build, licences, out] => pack(platform, build, licences, out),
        _ => stop("pack <x64 or arm64> <build folder> <THIRD-PARTY.txt> <setup.exe to create>"),
    }
}

fn pack(platform: &str, build: &str, licences: &str, out: &str) {
    let (mut files, program) = collect(build);
    let list = std::fs::read_to_string(RUNTIME).unwrap();
    if let Err(e) = checks::runtime(platform, &files, &list) {
        stop(&format!("The runtime differs from crates/setup/runtime.txt:\n{e}"));
    }
    let empty = read(&Path::new(build).join("setup.exe"));
    let home = std::env::var("USERPROFILE").expect("USERPROFILE");
    let user = std::env::var("USERNAME").expect("USERNAME");
    for (name, d) in [(PROGRAM, &program), ("setup.exe", &empty)] {
        if let Err(e) = checks::program(d, &user, &home) {
            stop(&format!("{name}: {e}"));
        }
    }
    files.push((PROGRAM.into(), program));
    files.push((REMOVER.into(), empty.clone()));
    let licence = concat!(env!("CARGO_MANIFEST_DIR"), "/../../LICENSE");
    files.push(("LICENSE.txt".into(), read(Path::new(licence))));
    files.push(("THIRD-PARTY.txt".into(), read(Path::new(licences))));
    let content = archive::pack(&files).expect("files of the runtime have changed, see archive.rs");
    assert_eq!(archive::unpack(&content).unwrap(), files);
    std::fs::write(out, empty).unwrap();
    // SAFETY: the texts end with a zero, the size belongs to the content.
    unsafe {
        let h = BeginUpdateResourceW(setup::wide(out).as_ptr(), 0);
        assert!(!h.is_null());
        let ok = UpdateResourceW(
            h,
            10 as _,
            setup::wide("CONTENT").as_ptr(),
            0x409,
            content.as_ptr().cast(),
            content.len() as u32,
        );
        assert!(ok != 0 && EndUpdateResourceW(h, 0) != 0);
    }
    let raw: usize = files.iter().map(|f| f.1.len()).sum();
    println!(
        "{} files, {} MB, installer {} MB",
        files.len(),
        raw / 1_000_000,
        std::fs::metadata(out).unwrap().len() / 1_000_000
    );
}
