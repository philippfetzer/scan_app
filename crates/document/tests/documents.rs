//! PDFs as a whole: create, protect, append, read back.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
mod common;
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
    common::leave_at_once();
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
}

#[test]
fn pictures_know_their_size_on_paper() {
    let grey = Steps {
        mode: Mode::Grey,
        ..Steps::default()
    };
    let density = |d: &[u8]| (d[..4].to_vec(), d[6..11].to_vec(), d[13..18].to_vec());
    let expected = (vec![0xff, 0xd8, 0xff, 0xe0], b"JFIF\0".to_vec(), vec![1, 1, 44, 1, 44]);
    let changed = export::picture(&jpeg(), &grey, 300, false).unwrap();
    assert_eq!(density(&changed), expected);
    // The picture is passed through byte for byte, with or without a header of its own
    let same = export::picture(&jpeg(), &Steps::default(), 300, false).unwrap();
    assert_eq!(density(&same), expected);
    assert_eq!((&same[..13], &same[18..]), (&jpeg()[..13], &jpeg()[18..]));
    let bare = [&jpeg()[..2], &jpeg()[20..]].concat();
    let added = export::picture(&bare, &Steps::default(), 300, false).unwrap();
    assert_eq!(density(&added), expected);
    assert_eq!(added[20..], bare[2..]);
    assert_eq!(imaging::decode(&added).unwrap(), imaging::decode(&bare).unwrap());
}

/// Encrypts like other programs do, with two passwords and any permissions.
fn encrypted(owner: &str, user: &str, permissions: lopdf::Permissions) -> Vec<u8> {
    use lopdf::{EncryptionState, EncryptionVersion, encryption::crypt_filters::*};
    use std::{collections::BTreeMap, sync::Arc};
    let plain = pdf::create(vec![page(&Steps::default(), Quality::Small)], &meta(None, false)).unwrap();
    let mut doc = lopdf::Document::load_mem(&plain).unwrap();
    let filter: Arc<dyn CryptFilter> = Arc::new(Aes256CryptFilter);
    let state = EncryptionState::try_from(EncryptionVersion::V5 {
        encrypt_metadata: true,
        crypt_filters: BTreeMap::from([(b"StdCF".to_vec(), filter)]),
        file_encryption_key: &[7; 32],
        stream_filter: b"StdCF".to_vec(),
        string_filter: b"StdCF".to_vec(),
        owner_password: owner,
        user_password: user,
        permissions,
    })
    .unwrap();
    doc.encrypt(&state).unwrap();
    let mut out = Vec::new();
    doc.save_to(&mut out).unwrap();
    out
}

#[test]
fn appending_never_weakens_protection() {
    use lopdf::Permissions;
    let all = Permissions::all();
    for (owner, user, permissions, password) in [
        // Opens for everyone, but has restrictions
        ("owner", "", Permissions::PRINTABLE, None),
        ("owner", "", Permissions::PRINTABLE, Some("owner")),
        // The second password would be lost
        ("owner", "user", all, Some("user")),
        ("owner", "user", all, Some("owner")),
        ("same", "same", Permissions::PRINTABLE, Some("same")),
    ] {
        let data = encrypted(owner, user, permissions);
        assert_eq!(pdf::inspect(&data, password), Err(Error::Restricted), "{owner} {user}");
        let more = pdf::append(&data, password, vec![page(&Steps::default(), Quality::Small)], false);
        assert_eq!(more, Err(Error::Restricted));
        // Printing is still possible
        if password.is_some() {
            draw(&data, "restricted", password);
        }
    }
    let data = encrypted("same", "same", all);
    assert!(pdf::inspect(&data, Some("same")).unwrap().protected);
    assert_eq!(pdf::inspect(&data, None), Err(Error::PasswordNeeded));
}

#[test]
fn metadata_cannot_fill_the_memory() {
    let plain = pdf::create(vec![page(&Steps::default(), Quality::Small)], &meta(None, true)).unwrap();
    let mut doc = lopdf::Document::load_mem(&plain).unwrap();
    // The mark of PDF/A behind the limit is not found, which shows that reading stops there
    let mut text = vec![b' '; 3 << 20];
    text.extend(b"pdfaid");
    let mut s = lopdf::Stream::new(lopdf::Dictionary::new(), text);
    s.compress().unwrap();
    let id = doc.add_object(s);
    doc.catalog_mut().unwrap().set("Metadata", id);
    let mut data = Vec::new();
    doc.save_to(&mut data).unwrap();
    assert!(!pdf::inspect(&data, None).unwrap().archive);
}

/// Pages of 8 x 8 pixels in one shade each. A `true` marks a small preview, which is not a page.
fn tiff(big_endian: bool, pages: &[(u8, bool)]) -> Vec<u8> {
    let two = |v: u16| if big_endian { v.to_be_bytes() } else { v.to_le_bytes() };
    let four = |v: u32| if big_endian { v.to_be_bytes() } else { v.to_le_bytes() };
    let mut out = if big_endian {
        b"MM\0*".to_vec()
    } else {
        b"II*\0".to_vec()
    };
    out.extend(four(8));
    for (n, (shade, preview)) in pages.iter().enumerate() {
        let pixels = out.len() as u32 + 2 + 9 * 12 + 4;
        out.extend(two(9));
        for (tag, value) in [
            (254u16, u32::from(*preview)),
            (256, 8),
            (257, 8),
            (258, 8),
            (259, 1),
            (262, 1),
            (273, pixels),
            (278, 8),
            (279, 64),
        ] {
            out.extend(two(tag));
            out.extend(two(4));
            out.extend(four(1));
            out.extend(four(value));
        }
        out.extend(four(if n + 1 < pages.len() { pixels + 64 } else { 0 }));
        out.extend([*shade; 64]);
    }
    out
}

#[test]
fn every_page_of_a_tiff_is_printed() {
    common::leave_at_once();
    let file = std::env::temp_dir().join(format!("mescan-pages-{}.tif", std::process::id()));
    let open = |data: &[u8]| {
        std::fs::write(&file, data).unwrap();
        Source::open(&file, None)
    };
    for big_endian in [false, true] {
        let s = open(&tiff(
            big_endian,
            &[(200, false), (90, true), (20, false), (120, false)],
        ))
        .unwrap();
        assert_eq!(s.pages().unwrap(), 3);
        for (n, shade) in [(1, 20), (0, 200), (2, 120)] {
            assert_eq!(s.sheet(n, (50, 50)).unwrap().get_pixel(25, 25).0, [shade; 3]);
        }
        assert!(s.sheet(3, (50, 50)).is_err());
        let single = open(&tiff(big_endian, &[(200, false)])).unwrap();
        assert_eq!(single.pages().unwrap(), 1);
        assert!(single.sheet(1, (50, 50)).is_err());
        assert!(single.sheet(0, (0, 50)).is_err());
        // The preview comes first
        for pages in [&[(90, true), (20, false)][..], &[(90, true), (20, false), (90, true)]] {
            let s = open(&tiff(big_endian, pages)).unwrap();
            assert_eq!(s.pages().unwrap(), 1);
            assert_eq!(s.sheet(0, (50, 50)).unwrap().get_pixel(25, 25).0, [20; 3]);
        }
        // The rest is missing: better nothing than only a part
        let whole = tiff(big_endian, &[(200, false), (20, false)]);
        assert!(open(&whole[..190]).is_err());
        let mut cycle = tiff(big_endian, &[(200, false)]);
        let first = cycle[4..8].to_vec();
        cycle[118..122].copy_from_slice(&first);
        assert!(open(&cycle).is_err());
        assert!(open(&tiff(big_endian, &[(90, true)])).is_err());
        let mut too_many_tags = vec![0; 8 + 2 + 4097 * 12 + 4];
        too_many_tags[..8].copy_from_slice(&whole[..8]);
        too_many_tags[8..10].copy_from_slice(&[0x10, 0x10]);
        assert!(open(&too_many_tags).is_err());
    }
    std::fs::remove_file(file).unwrap();
}

/// The ranges of a character map may only differ in the last byte, and a block holds at most 100 of them.
#[test]
fn character_map_follows_the_standard() {
    let mut p = page(&Steps::default(), Quality::Small);
    p.words = words();
    let data = pdf::create(vec![p], &meta(None, true)).unwrap();
    let doc = lopdf::Document::load_mem(&data).unwrap();
    let map = doc
        .objects
        .values()
        .filter_map(|o| String::from_utf8(o.as_stream().ok()?.decompressed_content().ok()?).ok())
        .find(|t| t.contains("beginbfrange"))
        .unwrap();
    let mut next = 0u32;
    for block in map.split("beginbfrange\n").skip(1) {
        let ranges: Vec<&str> = block.lines().take_while(|l| *l != "endbfrange").collect();
        assert!(ranges.len() <= 100);
        for r in ranges {
            let v: Vec<u32> = r
                .split(' ')
                .map(|t| u32::from_str_radix(t.trim_matches(['<', '>']), 16).unwrap())
                .collect();
            assert!(v[0] == next && v[2] == v[0] && v[0] >> 8 == v[1] >> 8, "{r}");
            next = v[1] + 1;
        }
    }
    assert_eq!(next, 0x1_0000);
}
