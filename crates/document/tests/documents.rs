//! PDFs as a whole: create, protect, append, read back.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
use document::{
    Error,
    export::{self, Quality},
    imaging::{self, Mode, Steps},
    pdf::{self, Meta, PdfPage, Picture},
    recognition::Word,
    rendering::Source,
};
use image::{DynamicImage, Rgb, RgbImage};

fn jpeg() -> Vec<u8> {
    let i = RgbImage::from_fn(620, 877, |x, y| {
        Rgb(if x / 40 % 2 == 0 && y / 30 % 3 == 0 {
            [20, 30, 90]
        } else {
            [250, 250, 245]
        })
    });
    imaging::encode_jpeg(&DynamicImage::ImageRgb8(i), 90).unwrap()
}

fn meta<'a>(password: Option<&'a str>, archive: bool) -> Meta<'a> {
    Meta {
        title: "Contrôle <&> 検査 हिन्दी",
        time: 1_798_585_200_000,
        offset: 330,
        archive,
        password,
    }
}

fn page(steps: &Steps, quality: Quality) -> PdfPage {
    export::pdf_page(&jpeg(), steps, 75, quality, None).unwrap()
}

fn words() -> Vec<Word> {
    ["Rechnung", "漢字", "かな", "한국어", "हिन्दी", "😀", "Ende"]
        .iter()
        .enumerate()
        .map(|(i, t)| Word {
            text: (*t).into(),
            x: 40.0,
            y: 50.0 + 60.0 * i as f32,
            width: 200.0,
            height: 30.0,
            ends_line: true,
        })
        .collect()
}

fn draw(data: &[u8], name: &str, password: Option<&str>) -> RgbImage {
    let p = std::env::temp_dir().join(format!("mescan-{name}-{}.pdf", std::process::id()));
    std::fs::write(&p, data).unwrap();
    let r = Source::open(&p, password).unwrap().sheet(0, (620, 877));
    std::fs::remove_file(p).unwrap();
    r.unwrap()
}

#[test]
fn windows_draws_what_was_scanned() {
    let original = imaging::decode(&jpeg()).unwrap();
    for (name, mode) in [("colour", Mode::Colour), ("grey", Mode::Grey), ("bw", Mode::BlackWhite)] {
        let steps = Steps {
            mode,
            ..Steps::default()
        };
        let mut p = page(&steps, Quality::Best);
        p.words = words();
        let got = draw(&pdf::create(vec![p], &meta(None, true)).unwrap(), name, None);
        for (x, y) in [(20, 15), (60, 15), (20, 100), (300, 455)] {
            let (a, b) = (got.get_pixel(x, y).0[0], original.get_pixel(x, y).0[0]);
            assert!(a.abs_diff(b) < 45, "{name} {x},{y}: {a} instead of {b}");
        }
    }
}

#[test]
fn text_of_every_script_can_be_read_back() {
    let mut p = page(&Steps::default(), Quality::Small);
    p.words = words();
    let data = pdf::create(vec![p], &meta(None, false)).unwrap();
    let doc = lopdf::Document::load_mem(&data).unwrap();
    let text = doc.extract_text(&[1]).unwrap();
    for w in words() {
        assert!(text.contains(&w.text), "{} missing in {text:?}", w.text);
    }
}

#[test]
fn passwords_in_any_script_protect_the_file() {
    for password in ["Crème-Brûlée", "パスワード", "पासवर्ड", "x"] {
        let data = pdf::create(
            vec![page(&Steps::default(), Quality::Medium)],
            &meta(Some(password), false),
        )
        .unwrap();
        assert!(
            !data.windows(8).any(|w| w == b"Me.Scan)"),
            "metadata must be encrypted as well"
        );
        assert_eq!(pdf::inspect(&data, None), Err(Error::PasswordNeeded));
        assert_eq!(pdf::inspect(&data, Some("wrong")), Err(Error::PasswordNeeded));
        assert!(pdf::inspect(&data, Some(password)).unwrap().protected);
        draw(&data, "password", Some(password));
        let more = pdf::append(
            &data,
            Some(password),
            vec![page(&Steps::default(), Quality::Small)],
            false,
        )
        .unwrap();
        assert_eq!(
            pdf::inspect(&more, None),
            Err(Error::PasswordNeeded),
            "protection must stay"
        );
        assert_eq!(pdf::inspect(&more, Some(password)).unwrap().pages, 2);
    }
    let both = pdf::create(vec![page(&Steps::default(), Quality::Small)], &meta(Some("x"), true));
    assert_eq!(both, Err(Error::PasswordWithArchive));
}

#[test]
fn appending_keeps_the_old_pages() {
    let first = pdf::create(vec![page(&Steps::default(), Quality::Best)], &meta(None, true)).unwrap();
    assert!(pdf::inspect(&first, None).unwrap().archive);
    let steps = Steps {
        mode: Mode::BlackWhite,
        ..Steps::default()
    };
    for at_start in [false, true] {
        let both = pdf::append(
            &first,
            None,
            vec![page(&steps, Quality::Small), page(&steps, Quality::Small)],
            at_start,
        )
        .unwrap();
        assert_eq!(pdf::inspect(&both, None).unwrap().pages, 3);
        let doc = lopdf::Document::load_mem(&both).unwrap();
        let old = doc.get_pages()[&if at_start { 3 } else { 1 }];
        assert_eq!(
            doc.get_page_images(old).unwrap()[0].color_space.as_deref(),
            Some("DeviceRGB")
        );
        draw(&both, "append", None);
    }
}

#[test]
fn damaged_files_are_refused() {
    let good = pdf::create(vec![page(&Steps::default(), Quality::Small)], &meta(None, false)).unwrap();
    for bad in [
        &b""[..],
        b"%PDF-1.7",
        b"nonsense",
        &good[..200],
        b"%PDF-1.4\ntrailer<</Root 1 0 R>>\nstartxref\n9999999999\n%%EOF",
    ] {
        assert!(pdf::inspect(bad, None).is_err());
        assert!(pdf::append(bad, None, vec![page(&Steps::default(), Quality::Small)], false).is_err());
    }
    // Flipped bytes may damage the file but never crash the app
    for i in (0..good.len()).step_by(good.len() / 60) {
        let mut b = good.clone();
        b[i] ^= 0x55;
        let _ = pdf::append(&b, None, vec![page(&Steps::default(), Quality::Small)], false);
    }
}

#[test]
fn untouched_pages_keep_the_original_image() {
    let Picture::Jpeg { data, .. } = page(&Steps::default(), Quality::Best).picture else {
        panic!()
    };
    assert_eq!(data, jpeg());
    assert_eq!(export::picture(&jpeg(), &Steps::default(), false).unwrap(), jpeg());
}
