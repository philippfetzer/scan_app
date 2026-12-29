//! Builds the installer: `pack <build folder> <setup.exe to create>`
#![allow(clippy::unwrap_used, clippy::expect_used)]
use setup::{REMOVER, archive};
use std::path::Path;
use windows_sys::Win32::System::LibraryLoader::{BeginUpdateResourceW, EndUpdateResourceW, UpdateResourceW};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [build, out] = args.as_slice() else {
        println!("pack <build folder> <setup.exe to create>");
        std::process::exit(2);
    };
    let build = Path::new(build);
    let mut files: Vec<(String, Vec<u8>)> = archive::collect(build)
        .unwrap()
        .into_iter()
        .map(|n| (n.clone(), std::fs::read(build.join(&n)).unwrap()))
        .collect();
    let empty = std::fs::read(build.join("setup.exe")).unwrap();
    files.push((REMOVER.into(), empty.clone()));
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
