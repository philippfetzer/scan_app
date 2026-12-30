#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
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
    s.save().unwrap();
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
