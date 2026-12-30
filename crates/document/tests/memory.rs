//! How much memory unknown files may take. A single test, because everything in this program is counted.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod common;
use document::{
    Error, guard, imaging,
    pdf::{self, Meta, PdfPage, Picture},
    rendering::Source,
};
use image::{DynamicImage, RgbImage};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
};

struct Counter;
static NOW: AtomicUsize = AtomicUsize::new(0);
static MOST: AtomicUsize = AtomicUsize::new(0);
#[global_allocator]
static COUNTER: Counter = Counter;

// SAFETY: passes every call on unchanged.
unsafe impl GlobalAlloc for Counter {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        MOST.fetch_max(NOW.fetch_add(l.size(), Relaxed) + l.size(), Relaxed);
        unsafe { System.alloc(l) }
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        MOST.fetch_max(NOW.fetch_add(l.size(), Relaxed) + l.size(), Relaxed);
        unsafe { System.alloc_zeroed(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        NOW.fetch_sub(l.size(), Relaxed);
        unsafe { System.dealloc(p, l) }
    }
}

/// Result and additional memory in MB
fn measure<T>(work: impl FnOnce() -> T) -> (T, usize) {
    let before = NOW.load(Relaxed);
    MOST.store(before, Relaxed);
    let r = work();
    (r, (MOST.load(Relaxed) - before) >> 20)
}

/// A list of numbers that unpacks to this many MB, and to sixty times as much once it is understood
fn bomb(megabytes: usize) -> Vec<u8> {
    let list = [b"9 0 [".to_vec(), b"0 ".repeat(megabytes << 19), b"]".to_vec()].concat();
    let mut packed = lopdf::Stream::new(lopdf::Dictionary::new(), list);
    packed.compress().unwrap();
    let packed = packed.content;
    let head = format!(
        "<</Type/ObjStm/N 1/First 4/Filter/FlateDecode/Length {}>>stream\n",
        packed.len()
    );
    let stream = [head.as_bytes(), &packed, b"\nendstream"].concat();
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut table = String::from("xref\n0 5\n0000000000 65535 f \n");
    let page = b"<</Type/Page/Parent 2 0 R/MediaBox[0 0 9 9]>>";
    let tree = b"<</Type/Pages/Kids[3 0 R]/Count 1>>";
    for (n, o) in [&b"<</Type/Catalog/Pages 2 0 R>>"[..], tree, page, &stream]
        .iter()
        .enumerate()
    {
        table += &format!("{:010} 00000 n \n", out.len());
        out.extend(format!("{} 0 obj\n", n + 1).bytes());
        out.extend(*o);
        out.extend(b"\nendobj\n");
    }
    let at = out.len();
    out.extend(format!("{table}trailer\n<</Size 5/Root 1 0 R>>\nstartxref\n{at}\n%%EOF\n").bytes());
    out
}

/// Not a test, but the other process that reads unknown files first
#[test]
#[ignore]
fn helper() {
    std::process::exit(guard::serve());
}

#[test]
fn unknown_files_cannot_take_all_memory() {
    common::leave_at_once();
    guard::use_program(
        std::env::current_exe().unwrap(),
        &["--exact", "helper", "--ignored", "--nocapture", "--test-threads=1"],
    );
    for (megabytes, size) in [(31, 40_000), (32, 40_000), (200, 210_000)] {
        let file = bomb(megabytes);
        assert!(file.len() < size);
        let ((looked, printed), most) = measure(|| {
            let printed = Source::read(file.clone(), Some("x")).map(drop);
            (pdf::inspect(&file, None), printed)
        });
        assert!(most < 130, "{megabytes}: {most} MB");
        assert_eq!((looked, printed), (Err(Error::TooLarge), Err(Error::TooLarge)));
    }

    // 200 scans
    let mut noise = 1u32;
    let picture = RgbImage::from_fn(500, 700, |_, _| {
        noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        image::Rgb(noise.to_le_bytes()[1..].try_into().unwrap())
    });
    let data = imaging::encode_jpeg(&DynamicImage::ImageRgb8(picture), 70).unwrap();
    let page = || PdfPage {
        picture: Picture::Jpeg {
            data: data.clone(),
            grey: false,
        },
        width: 500,
        height: 700,
        size: (595.0, 842.0),
        words: Vec::new(),
    };
    let meta = |password| Meta {
        title: "t",
        time: 1_800_000_000_000,
        offset: 60,
        archive: false,
        password,
    };
    for password in [None, Some("long enough")] {
        let large = pdf::create((0..200).map(|_| page()).collect(), &meta(password)).unwrap();
        assert!(large.len() > 30 << 20, "{}", large.len());
        assert_eq!(pdf::inspect(&large, password).unwrap().pages, 200);
        let more = pdf::append(&large, password, vec![page()], false).unwrap();
        assert_eq!(Source::read(more, password).unwrap().pages(), Ok(201));
    }
    // The reason still arrives
    let locked = pdf::create(vec![page()], &meta(Some("long enough"))).unwrap();
    assert_eq!(pdf::inspect(&locked, None), Err(Error::PasswordNeeded));
    assert_eq!(pdf::inspect(b"%PDF-1.7 nothing", None), Err(Error::PdfDamaged));

    // Printing a large picture needs little more than the picture itself, here 183 MB
    let big = {
        let mut out = std::io::Cursor::new(Vec::new());
        RgbImage::new(8000, 8000)
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    };
    let source = Source::read(big, None).unwrap();
    let (sheet, most) = measure(|| source.sheet(0, (2480, 3508)).unwrap());
    assert_eq!(sheet.dimensions(), (2480, 3508));
    assert!(most < 120, "{most} MB");
}
