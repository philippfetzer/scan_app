#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod common;
use document::{
    export, files,
    imaging::{self, Steps},
    session::Store,
};
use image::{DynamicImage, Rgb, RgbImage};
use std::fs;
use std::os::windows::fs::OpenOptionsExt;

fn setup(name: &str) -> Store {
    let base = std::env::temp_dir().join(format!("MeScan-check-{}-{name}", std::process::id()));
    fs::create_dir(&base).unwrap();
    Store::new(base).unwrap()
}
fn sample() -> Vec<u8> {
    let img = RgbImage::from_fn(800, 800, |x, y| {
        Rgb(if (635..665).contains(&x) && (395..405).contains(&y) {
            [230, 0, 0]
        } else {
            [255; 3]
        })
    });
    imaging::encode_jpeg(&DynamicImage::ImageRgb8(img), 95).unwrap()
}
fn mask() -> Steps {
    Steps {
        redact: vec![[0.78, 0.48, 0.84, 0.52]],
        ..Default::default()
    }
}
#[test]
fn redaction_after_straightening() {
    let red = |angle| {
        let png = export::picture(&sample(), &Steps { angle, ..mask() }, 300, true).unwrap();
        imaging::decode(&png)
            .unwrap()
            .pixels()
            .filter(|p| p[0] > 160 && p[1] < 70 && p[2] < 70)
            .count()
    };
    assert_eq!(red(0.0), 0);
    assert_eq!(red(10.0), 0, "red pixels in PNG after changing the angle");
}
#[test]
fn recovery_after_redacting() {
    let st = setup("backup");
    let mut s = st.create("A").unwrap();
    s.add(0, &sample(), 300).unwrap();
    s.data.pages[0].steps = mask();
    s.save().unwrap();
    let id = s.id();
    drop(s);
    fs::write(st.folder().join(&id).join("session.json"), b"{").unwrap();
    let r = st.open(&id).unwrap();
    assert!(r.data.needs_review);
    let count = r.data.pages[0].steps.redact.len();
    drop(r);
    fs::remove_dir_all(st.folder()).unwrap();
    assert_eq!(count, 1, "masks after silent fallback");
}
#[test]
fn retry_add_after_metadata_failure() {
    let st = setup("retry");
    let mut s = st.create("B").unwrap();
    let lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(st.folder().join(s.id()).join("session.json"))
        .unwrap();
    assert!(s.add(0, &sample(), 300).is_err());
    drop(lock);
    s.add(0, &sample(), 300).unwrap();
    let count = s.data.pages.len();
    drop(s);
    fs::remove_dir_all(st.folder()).unwrap();
    assert_eq!(count, 1, "pages for a single scan plus retry");
}
#[test]
fn removal_interrupted() {
    let st = setup("remove");
    let mut s = st.create("C").unwrap();
    let p = s.add(0, &sample(), 300).unwrap();
    let id = s.id();
    let lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(st.folder().join(&id).join("session.json"))
        .unwrap();
    assert!(s.remove(&p.id).is_err());
    drop(lock);
    drop(s);
    let r = st.open(&id).unwrap();
    let all = r.data.pages.iter().all(|p| r.original(&p.id).is_ok());
    drop(r);
    fs::remove_dir_all(st.folder()).unwrap();
    assert!(all, "reopened with missing page file");
}
#[test]
fn neighboring_file_survives_replace() {
    let st = setup("neighbor");
    let p = st.folder().join("test.pdf");
    let other = p.with_extension("new");
    fs::write(&p, b"old").unwrap();
    fs::write(&other, b"mine").unwrap();
    files::replace(&p, b"changed").unwrap();
    let ok = fs::read(other).is_ok_and(|v| v == b"mine");
    fs::remove_dir_all(st.folder()).unwrap();
    assert!(ok, "test.new lost");
}
#[test]
fn newer_format_with_old_backup() {
    let st = setup("newer");
    let mut s = st.create("D").unwrap();
    s.add(0, &sample(), 300).unwrap();
    let id = s.id();
    drop(s);
    fs::write(
        st.folder().join(&id).join("session.json"),
        br#"{"version":99,"schema":"different"}"#,
    )
    .unwrap();
    let refused = matches!(st.open(&id), Err(document::Error::Newer));
    fs::remove_dir_all(st.folder()).unwrap();
    assert!(refused, "newer session was opened");
}
#[test]
fn white_page_classification() {
    let st = setup("blank");
    let mut s = st.create("E").unwrap();
    let img = RgbImage::from_pixel(800, 800, Rgb([255; 3]));
    assert!(imaging::examine(&img).blank);
    let white = imaging::encode_jpeg(&DynamicImage::ImageRgb8(img), 95).unwrap();
    let page = s.add(0, &white, 300).unwrap();
    drop(s);
    fs::remove_dir_all(st.folder()).unwrap();
    assert!(page.blank, "white scan stored without blank flag");
}

#[test]
fn redaction_through_windows_pdf() {
    use document::{export::Quality, pdf, rendering::Source};
    let st = setup("pdf-redact");
    let file = st.folder().join("render.pdf");
    let red = |angle| {
        let p = export::pdf_page(&sample(), &Steps { angle, ..mask() }, 300, Quality::Medium, None).unwrap();
        let data = pdf::create(
            vec![p],
            &pdf::Meta {
                title: "test",
                time: 1_798_585_200_000,
                offset: 60,
                archive: false,
                password: None,
            },
        )
        .unwrap();
        fs::write(&file, data).unwrap();
        common::leave_at_once();
        let page = Source::open(&file, None).unwrap().sheet(0, (800, 800)).unwrap();
        page.pixels().filter(|p| p[0] > 160 && p[1] < 70 && p[2] < 70).count()
    };
    let before = red(0.);
    let after = red(10.);
    fs::remove_dir_all(st.folder()).unwrap();
    assert_eq!(before, 0);
    assert_eq!(after, 0, "red pixels in rendered PDF after changing the angle");
}

#[test]
fn monotonic_order_survives_clock_rollback() {
    let st = setup("clock");
    let mut first = st.create("future").unwrap();
    first.data.changed = i64::MAX;
    first.save().unwrap();
    let second = st.create("today").unwrap();
    assert_eq!(st.list()[0].id, second.id());
    first.touch().unwrap();
    assert_eq!(st.list()[0].id, first.id());
    drop((first, second));
    fs::remove_dir_all(st.folder()).unwrap();
}

#[test]
fn version_one_masks_require_explicit_review() {
    let st = setup("migration");
    let mut s = st.create("legacy").unwrap();
    s.add(0, &sample(), 300).unwrap();
    let id = s.id();
    let mut data = serde_json::to_value(&s.data).unwrap();
    data["version"] = 1.into();
    data["exported"] = true.into();
    data["pages"][0]["steps"] = serde_json::json!({"angle": 4.5, "redact": [[0.1, 0.1, 0.9, 0.9]]});
    drop(s);
    fs::write(
        st.folder().join(&id).join("session.json"),
        serde_json::to_vec(&data).unwrap(),
    )
    .unwrap();
    let s = st.open(&id).unwrap();
    assert!(s.data.needs_review && !s.data.exported);
    assert_eq!(s.data.pages[0].steps.mask_angle, 4.5);
    drop(s);
    fs::remove_dir_all(st.folder()).unwrap();
}

/// Keeps a file open without allowing others to replace or delete it, as some backup programs do.
fn hold(path: std::path::PathBuf) -> fs::File {
    fs::OpenOptions::new().read(true).share_mode(1).open(path).unwrap()
}

#[test]
fn a_scan_stays_on_the_disk_when_the_list_cannot_be_saved() {
    let st = setup("list");
    let mut s = st.create("").unwrap();
    let (id, folder) = (s.id(), st.folder().join(s.id()));
    let lock = hold(folder.join("session.json"));
    assert!(s.insert(0, &sample(), 300, None).is_err());
    assert!(s.data.pages.is_empty());
    drop(s);
    drop(lock);
    let s = st.open(&id).unwrap();
    assert!(s.data.pages.len() == 1 && s.data.needs_review);
    assert_eq!(s.original(&s.data.pages[0].id).unwrap(), sample());
    drop(s);
    fs::remove_dir_all(st.folder()).unwrap();
}

#[test]
fn retries_continue_with_the_stored_image() {
    let st = setup("again");
    let mut s = st.create("").unwrap();
    let folder = st.folder().join(s.id());
    let lock = hold(folder.join("session.json"));
    for _ in 0..3 {
        assert!(s.insert(0, &sample(), 300, None).is_err());
    }
    drop(lock);
    s.insert(0, &sample(), 300, None).unwrap();
    let id = s.id();
    drop(s);
    let pages = st.open(&id).unwrap().data.pages.len();
    // The same scan on purpose is another page
    let mut s = st.open(&id).unwrap();
    s.insert(1, &sample(), 300, None).unwrap();
    let more = s.data.pages.len();
    drop(s);
    fs::remove_dir_all(st.folder()).unwrap();
    assert_eq!((pages, more), (1, 2));
}

#[test]
fn a_failed_first_scan_leaves_no_session() {
    let st = setup("empty");
    assert!(st.keep(b"not a picture", 300).is_err());
    drop(st.create("").unwrap());
    let folders = fs::read_dir(st.folder())
        .unwrap()
        .flatten()
        .filter(|e| e.path().is_dir())
        .count();
    let (s, page) = st.keep(&sample(), 300).unwrap();
    assert_eq!(s.data.pages, [page]);
    drop(s);
    let sessions = st.list().len();
    fs::remove_dir_all(st.folder()).unwrap();
    assert_eq!((folders, sessions), (0, 1));
}

#[test]
fn late_corrections_respect_other_steps() {
    let st = setup("late");
    let (mut s, page) = st.keep(&sample(), 300).unwrap();
    let found = imaging::Findings {
        angle: 3.0,
        blank: false,
    };
    let steps = |angle| Steps {
        angle,
        ..Steps::default()
    };
    s.correct(&page.id, found, steps(3.0)).unwrap();
    s.correct(&page.id, found, steps(9.0)).unwrap();
    assert_eq!((s.data.pages[0].steps.angle, s.data.pages[0].skew), (3.0, 3.0));
    assert!(s.correct("other", found, steps(1.0)).is_err());
    drop(s);
    fs::remove_dir_all(st.folder()).unwrap();
}

#[test]
fn a_damaged_counter_stops_nothing() {
    let st = setup("counter");
    let (mut old, _) = st.keep(&sample(), 300).unwrap();
    old.touch().unwrap();
    let last = old.data.order;
    for damage in [&b""[..], b"\0\0", b"x", b"18446744073709551615"] {
        fs::write(st.folder().join("order"), damage).unwrap();
        let (new, _) = st.keep(&sample(), 300).unwrap();
        assert!(new.data.order > last, "{damage:?}");
        assert_eq!(st.list()[0].id, new.id());
        old.touch().unwrap();
        assert!(old.data.order > new.data.order);
        st.delete(&{
            let id = new.id();
            drop(new);
            id
        })
        .unwrap();
    }
    drop(old);
    fs::remove_dir_all(st.folder()).unwrap();
}

#[test]
fn one_lost_image_does_not_block_the_others() {
    let st = setup("missing");
    let (mut s, first) = st.keep(&sample(), 300).unwrap();
    s.add(1, &sample(), 300).unwrap();
    let id = s.id();
    drop(s);
    fs::remove_file(st.folder().join(&id).join(format!("{}.jpg", first.id))).unwrap();
    let s = st.open(&id).unwrap();
    assert_eq!((s.data.pages.len(), s.missing, s.data.needs_review), (1, 1, true));
    drop(s);
    let s = st.open(&id).unwrap();
    assert_eq!((s.data.pages.len(), s.missing, s.data.needs_review), (1, 0, true));
    drop(s);
    fs::remove_dir_all(st.folder()).unwrap();
}

#[test]
fn deleting_is_all_or_nothing() {
    let st = setup("delete");
    let (mut s, _) = st.keep(&sample(), 300).unwrap();
    let second = s.add(1, &sample(), 300).unwrap();
    let id = s.id();
    drop(s);
    let lock = hold(st.folder().join(&id).join(format!("{}.jpg", second.id)));
    assert_eq!(st.delete(&id), Err(document::Error::InUse));
    assert_eq!(st.open(&id).unwrap().data.pages.len(), 2);
    drop(lock);
    st.delete(&id).unwrap();
    // Rests of an interrupted deletion are never shown and disappear with the next start
    let rest = st.folder().join(format!("~deleted-{id}"));
    fs::create_dir(&rest).unwrap();
    fs::write(rest.join("1.jpg"), sample()).unwrap();
    assert!(st.list().is_empty());
    Store::new(st.folder()).unwrap();
    assert!(!rest.exists());
    fs::remove_dir_all(st.folder()).unwrap();
}

#[test]
fn sessions_that_cannot_be_opened_are_listed_with_the_reason() {
    let st = setup("problem");
    let ids: Vec<String> = (0..3).map(|_| st.keep(&sample(), 300).unwrap().0.id()).collect();
    let file = |n: usize| st.folder().join(&ids[n]).join("session.json");
    let lock = fs::OpenOptions::new().read(true).share_mode(0).open(file(0)).unwrap();
    fs::write(file(1), br#"{"version":99}"#).unwrap();
    // Not readable at all: the copy is used
    fs::remove_file(file(2)).unwrap();
    fs::create_dir(file(2)).unwrap();
    let list = st.list();
    let problem = |n: usize| list.iter().find(|s| s.id == ids[n]).unwrap().problem.clone();
    assert_eq!(problem(0), Some(document::Error::InUse));
    assert_eq!(problem(1), Some(document::Error::Newer));
    assert_eq!(problem(2), None);
    assert_eq!(st.open(&ids[0]).unwrap_err(), document::Error::InUse);
    assert_eq!(st.open(&ids[2]).unwrap().data.pages.len(), 1);
    drop(lock);
    // Nothing was changed while the file was in use
    assert!(!st.open(&ids[0]).unwrap().data.needs_review);
    fs::remove_dir_all(st.folder()).unwrap();
}

#[test]
fn panel_scan_survives_before_first_rename() {
    let st = setup("panel-cut");
    let id = "1700000000000-0";
    let folder = st.folder().join(id);
    fs::create_dir(&folder).unwrap();
    let jpeg = sample();
    fs::write(folder.join("~mescan-3-7.part"), &jpeg[..100]).unwrap();
    assert!(st.list().is_empty());
    fs::write(folder.join("~mescan-3-8.part"), &jpeg).unwrap();
    assert_eq!(st.list()[0].pages, 1);
    let s = st.open(id).unwrap();
    assert!(s.data.needs_review && !s.data.exported);
    assert_eq!(s.original(&s.data.pages[0].id).unwrap(), jpeg);
    assert!(st.list()[0].first.is_none());
    drop(s);
    assert_eq!(st.open(id).unwrap().data.pages.len(), 1);
    fs::remove_dir_all(st.folder()).unwrap();
}

#[test]
fn cleanup_spares_unknown_folders_and_late_scans() {
    let st = setup("unrelated");
    let other = st.folder().join("~deleted-receipts");
    fs::create_dir(&other).unwrap();
    let st = Store::new(st.folder()).unwrap();
    assert!(other.exists());
    let (s, _) = st.keep(&sample(), 300).unwrap();
    let (id, snapshot) = (s.id(), s.data.clone());
    let folder = st.folder().join(&id);
    drop(s);
    for name in ["~mescan-not-mine.part", "~mescan-42-9.part", "session.bak"] {
        let path = folder.join(name);
        if name == "session.bak" {
            fs::remove_file(&path).unwrap();
            fs::create_dir(&path).unwrap();
        } else {
            fs::write(&path, sample()).unwrap();
        }
        assert_eq!(st.delete_if(&id, Some(&snapshot)), Err(document::Error::InUse));
        assert!(path.exists());
        if path.is_file() {
            fs::remove_file(path).unwrap();
        }
    }
    fs::remove_dir_all(st.folder()).unwrap();
}

#[test]
fn session_paths_and_stored_dimensions_are_checked_before_preview() {
    let st = setup("bounds");
    let (mut s, _) = st.keep(&sample(), 300).unwrap();
    let id = s.id();
    fs::write(st.folder().join("outside.jpg"), sample()).unwrap();
    assert_eq!(s.original("../outside"), Err(document::Error::NotFound));
    s.data.pages[0].width = u32::MAX;
    s.save().unwrap();
    drop(s);
    assert_eq!(st.list()[0].problem, Some(document::Error::TooLarge));
    assert_eq!(st.open(&id).unwrap_err(), document::Error::TooLarge);
    let path = st.folder().join(&id).join("session.json");
    fs::File::create(&path).unwrap().set_len((16 << 20) + 1).unwrap();
    assert_eq!(st.open(&id).unwrap_err(), document::Error::TooLarge);
    assert_eq!(fs::metadata(path).unwrap().len(), (16 << 20) + 1);
    fs::remove_dir_all(st.folder()).unwrap();
}

#[test]
fn a_finished_scan_with_a_temporary_name_is_rescued() {
    let st = setup("staged");
    let (s, _) = st.keep(&sample(), 300).unwrap();
    let (id, folder) = (s.id(), st.folder().join(s.id()));
    drop(s);
    let jpeg = sample();
    fs::write(folder.join("~mescan-1-1.part"), &jpeg).unwrap();
    fs::write(folder.join("~mescan-1-2.part"), &jpeg[..jpeg.len() / 2]).unwrap();
    let mut s = st.open(&id).unwrap();
    assert!(s.data.pages.len() == 2 && s.data.needs_review);
    s.data.needs_review = false;
    s.save().unwrap();
    let data = s.data.clone();
    drop(s);
    // The rest of a write is no reason to keep the session
    st.delete_if(&id, Some(&data)).unwrap();
    fs::remove_dir_all(st.folder()).unwrap();
}
