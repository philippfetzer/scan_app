//! Documents made to do harm, and traces that must not leave the PC.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use document::{
    Error, export,
    imaging::{self, Mode, Steps},
    pdf::{self, PdfPage, Picture},
};
use image::{DynamicImage, Rgb, RgbImage};
use jpeg_encoder::{ColorType, Encoder, SamplingFactor};
use lopdf::{Document, Object, StringFormat, dictionary};

const PAGE: (u32, u32) = (603, 805);
/// Hidden place in the unturned scan
const SECRET: [u32; 4] = [205, 301, 397, 347];

fn has(d: &[u8], text: &[u8]) -> bool {
    d.windows(text.len()).any(|w| w == text)
}

/// Paper with neighbouring lines, and a coloured text in the middle
fn scan(secret: bool) -> RgbImage {
    let [l, t, r, b] = SECRET;
    RgbImage::from_fn(PAGE.0, PAGE.1, |x, y| {
        let inside = (l..r).contains(&x) && (t..b).contains(&y);
        Rgb(if secret && inside && (x / 5 + y / 7) % 2 == 0 {
            [200, 10, 60]
        } else if !inside && y % 60 < 12 && x % 9 < 4 {
            [110, 110, 120]
        } else {
            [240 - (x / 60) as u8, 236, 222]
        })
    })
}

fn jpeg(i: &RgbImage, sampling: SamplingFactor) -> Vec<u8> {
    let mut out = Vec::new();
    let mut e = Encoder::new(&mut out, 60);
    e.set_sampling_factor(sampling);
    e.encode(i, i.width() as u16, i.height() as u16, ColorType::Rgb)
        .unwrap();
    out
}

/// Smallest frame that covers the hidden place on the page as the user sees it while drawing
fn cover(turns: u8, angle: f32, margin: f32) -> imaging::Frame {
    let (w, h) = (PAGE.0 as f32, PAGE.1 as f32);
    let (tw, th) = if turns % 2 == 1 { (h, w) } else { (w, h) };
    let room = (margin * w.max(h)).round();
    let (sin, cos) = angle.to_radians().sin_cos();
    let [l, t, r, b] = SECRET.map(|v| v as f32);
    let corners = [(l, t), (r, t), (l, b), (r, b)].map(|(x, y)| {
        let (x, y) = match turns {
            1 => (h - y, x),
            2 => (w - x, h - y),
            3 => (y, w - x),
            _ => (x, y),
        };
        let (x, y) = (x - tw / 2.0, y - th / 2.0);
        (x * cos - y * sin + tw / 2.0 + room, x * sin + y * cos + th / 2.0 + room)
    });
    let edge = |f: fn(f32, f32) -> f32, of: fn(&(f32, f32)) -> f32| corners.iter().map(of).reduce(f).unwrap();
    let (cw, ch) = (tw + 2.0 * room, th + 2.0 * room);
    [
        edge(f32::min, |c| c.0) / cw,
        edge(f32::min, |c| c.1) / ch,
        edge(f32::max, |c| c.0) / cw,
        edge(f32::max, |c| c.1) / ch,
    ]
}

#[test]
fn hidden_content_leaves_no_trace() {
    let png = |i: &RgbImage| {
        let mut out = std::io::Cursor::new(Vec::new());
        i.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    };
    let full = |i: &RgbImage| jpeg(i, SamplingFactor::R_4_4_4);
    let half = |i: &RgbImage| jpeg(i, SamplingFactor::R_4_2_2);
    let quarter = |i: &RgbImage| jpeg(i, SamplingFactor::R_4_2_0);
    let (dirty, blank) = (scan(true), scan(false));
    let files = [
        (png(&dirty), png(&blank)),
        (full(&dirty), full(&blank)),
        (half(&dirty), half(&blank)),
        (quarter(&dirty), quarter(&blank)),
    ];
    for (n, (with, without)) in files.iter().enumerate() {
        assert_ne!(with, without);
        for turns in 0..4 {
            // The last one is a session of the first version, straightened after the area was drawn
            for (angle, mask_angle) in [(0.0, 0.0), (3.0, 3.0), (-7.5, -7.5), (2.0, 0.0)] {
                for (margin, mode, clean) in [(0.0, Mode::Colour, false), (0.1, Mode::Grey, true)] {
                    let steps = Steps {
                        turns,
                        angle,
                        mask_angle,
                        margin,
                        mode,
                        clean,
                        redact: vec![cover(turns, mask_angle, margin)],
                        ..Steps::default()
                    };
                    let page = export::finished(with, &steps).unwrap();
                    let same = page == export::finished(without, &steps).unwrap();
                    assert!(same, "file {n}, {steps:?}");
                }
            }
        }
    }
}

#[test]
fn hiding_spares_the_neighbours() {
    let original = scan(true);
    let [l, t, r, b] = SECRET;
    let steps = Steps {
        redact: vec![cover(0, 0.0, 0.0)],
        ..Steps::default()
    };
    for sampling in [SamplingFactor::R_4_4_4, SamplingFactor::R_4_2_0] {
        let data = jpeg(&original, sampling);
        let (before, page) = (
            imaging::decode(&data).unwrap(),
            export::finished(&data, &steps).unwrap(),
        );
        for (x, y, p) in page.enumerate_pixels() {
            let inside = (l..r).contains(&x) && (t..b).contains(&y);
            assert_eq!(inside, *p == Rgb([0; 3]), "{x} {y}");
            // One block around the area may change, and the colours a little further away
            if !(l - 8..r + 8).contains(&x) || !(t - 8..b + 8).contains(&y) {
                let old = before.get_pixel(x, y);
                let change = p.0.iter().zip(old.0).map(|(a, b)| a.abs_diff(b)).max().unwrap();
                assert!(change < 60, "{x} {y} {p:?} {old:?}");
            }
        }
        // The rim looks like paper
        let rim = page.get_pixel(l - 1, t + 20);
        assert!(
            rim.0.iter().zip([236, 236, 222]).all(|(a, b)| a.abs_diff(b) < 14),
            "{rim:?}"
        );
    }
}

#[test]
fn reduced_pictures_hide_the_same_place() {
    let steps = Steps {
        redact: vec![cover(0, 0.0, 0.0)],
        ..Steps::default()
    };
    let mut small = imaging::reduced(&scan(true), 200);
    imaging::hide_reduced(&mut small, &steps, PAGE);
    assert!(small.pixels().all(|p| p[0] < 180 || p[1] > 100));
}

fn page() -> PdfPage {
    let i = DynamicImage::new_rgb8(20, 30);
    PdfPage {
        picture: Picture::Jpeg {
            data: imaging::encode_jpeg(&i, 80).unwrap(),
            grey: false,
        },
        width: 20,
        height: 30,
        size: (200.0, 300.0),
        words: Vec::new(),
    }
}

fn raw(objects: &[(u32, &str)]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut table = String::from("xref\n0 1\n0000000000 65535 f \n");
    for (id, text) in objects {
        table += &format!("{id} 1\n{:010} 00000 n \n", out.len());
        out.extend(format!("{id} 0 obj\n{text}\nendobj\n").bytes());
    }
    let at = out.len();
    let size = u64::from(objects.iter().map(|o| o.0).max().unwrap()) + 1;
    out.extend(format!("{table}trailer\n<</Size {size}/Root 1 0 R>>\nstartxref\n{at}\n%%EOF\n").bytes());
    out
}

const TREE: (u32, &str) = (2, "<</Type/Pages/Kids[3 0 R]/Count 1>>");

#[test]
fn merged_files_run_and_carry_nothing() {
    let old = raw(&[
        (
            1,
            "<</Type/Catalog/Pages 2 0 R/OpenAction<</S/JavaScript/JS(RUNME1)>>/AA<</WC 6 0 R>>\
             /Names<</EmbeddedFiles<</Names[(x) 7 0 R]>>/JavaScript<</Names[(x) 6 0 R]>>/Dests 13 0 R>>\
             /AF[7 0 R]>>",
        ),
        TREE,
        (
            3,
            "<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 200]/AA<</O<</S/GoToR/F(RUNME2)/D[0/Fit]>>>>\
             /Annots[4 0 R 5 0 R 9 0 R 10 0 R 11 0 R 12 0 R]/Resources<</XObject<</AA 14 0 R/EF 14 0 R>>>>>>",
        ),
        (4, "<</Type/Annot/Subtype/Link/Rect[0 0 9 9]/A<</S/Launch/F(RUNME3)>>>>"),
        (
            5,
            "<</Type/Annot/Subtype/Link/Rect[0 0 9 9]/A<</S/URI/URI(https://example.com/a)/Next[6 0 R]>>>>",
        ),
        (6, "<</S/JavaScript/JS(RUNME4)>>"),
        (7, "<</Type/Filespec/F(x)/EF<</F 8 0 R>>>>"),
        (8, "<</Length 6>>stream\nRUNME5\nendstream"),
        (9, "<</Type/Annot/Subtype/FileAttachment/Rect[0 0 9 9]/FS 7 0 R>>"),
        (10, "<</Type/Annot/Subtype/Link/Rect[0 0 9 9]/A 15 0 R>>"),
        (11, "<</Type/Annot/Subtype/Link/Rect[0 0 9 9]/A<</S/GoTo/D(place)>>>>"),
        (
            12,
            "<</Type/Annot/Subtype/Link/Rect[0 0 9 9]/A<</S/URI/URI(file:///RUNME6)>>>>",
        ),
        (13, "<</Names[(place)[3 0 R/Fit]]>>"),
        (
            14,
            "<</Type/XObject/Subtype/Form/BBox[0 0 1 1]/Length 5>>stream\nDRAWN\nendstream",
        ),
        (15, "16 0 R"),
        (16, "<</Type/Action/S 17 0 R/JS(RUNME7)>>"),
        (17, "/JavaScript"),
        (18, "(NOBODY SEES THIS)"),
    ]);
    assert!(pdf::inspect(&old, None).unwrap().active);
    let new = pdf::append(&old, None, vec![page()], false).unwrap();
    let doc = Document::load_mem(&new).unwrap();
    let mut text = Vec::new();
    for o in doc.objects.values() {
        text.extend(format!("{o:?}").bytes());
        if let Ok(s) = o.as_stream() {
            text.extend(s.decompressed_content().unwrap_or_else(|_| s.content.clone()));
        }
    }
    for gone in ["RUNME", "NOBODY", "JavaScript", "Launch"] {
        assert!(!has(&text, gone.as_bytes()), "{gone}");
    }
    for stays in ["https://example.com/a", "place", "DRAWN"] {
        assert!(has(&text, stays.as_bytes()), "{stays}");
    }
    let t = pdf::inspect(&new, None).unwrap();
    assert!(!t.active && t.pages == 2);
    // Ordinary documents are not reported
    let mut own = Document::load_mem(&raw(&[
        (1, "<</Type/Catalog/Pages 2 0 R>>"),
        TREE,
        (3, "<</Type/Page/Parent 2 0 R>>"),
    ]))
    .unwrap();
    own.add_object(dictionary! { "T" => Object::String(b"nobody".to_vec(), StringFormat::Literal) });
    let mut data = Vec::new();
    own.save_to(&mut data).unwrap();
    assert!(!pdf::inspect(&data, None).unwrap().active);
}

/// Some viewers take the dictionary of a stream wherever a dictionary is expected, and few files describe an attached
/// file as the standard wants it.
#[test]
fn unusual_objects_hide_nothing() {
    let stream = |entries: &str| format!("<<{entries}/Length 1>>stream\nx\nendstream");
    let page = "<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 200]>>";
    let link = "<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 200]\
                /Annots[<</Type/Annot/Subtype/Link/Rect[0 0 9 9]/A 4 0 R>>]>>";
    let cases = [
        ("/OpenAction 4 0 R", page, stream("/S/JavaScript/JS(RUNME)")),
        ("", link, stream("/S/Launch/F(RUNME)")),
        ("/AcroForm 4 0 R", page, stream("/Fields[]/XFA(RUNME)")),
        ("/Names 4 0 R", page, stream("/JavaScript<</Names[(RUNME)5 0 R]>>")),
        ("/AF[4 0 R]", page, "<</EF<</F 5 0 R>>>>".into()),
        ("/AF[4 0 R]", page, "<</Type/FileSpec/Desc(a)/EF<</UF 5 0 R>>>>".into()),
        ("/AF[4 0 R]", page, "<</Type/Filespec/F(x)/EF 6 0 R>>".into()),
    ];
    for (entry, page_object, hidden) in cases {
        let catalog = format!("<</Type/Catalog/Pages 2 0 R{entry}>>");
        let old = raw(&[
            (1, &catalog),
            TREE,
            (3, page_object),
            (4, &hidden),
            (5, "<</Length 5>>stream\nRUNME\nendstream"),
            (6, "<</F 5 0 R>>"),
        ]);
        assert!(pdf::inspect(&old, None).unwrap().active, "{entry} {hidden}");
        let new = pdf::append(&old, None, vec![self::page()], false).unwrap();
        let all = format!("{:?}", Document::load_mem(&new).unwrap().objects);
        let content = Document::load_mem(&new).unwrap().objects.into_values().any(|o| {
            o.as_stream().is_ok_and(|s| {
                has(
                    &s.decompressed_content().unwrap_or_else(|_| s.content.clone()),
                    b"RUNME",
                )
            })
        });
        assert!(!all.contains("RUNME") && !content, "{entry} {hidden}");
        assert!(!pdf::inspect(&new, None).unwrap().active);
    }
}

#[test]
fn object_numbers_at_the_limit_do_no_harm() {
    let catalog = (1, "<</Type/Catalog/Pages 2 0 R>>");
    for id in [u32::MAX - 5, u32::MAX - 1, u32::MAX] {
        // Not used by anything
        let old = raw(&[catalog, TREE, (3, "<</Type/Page/Parent 2 0 R>>"), (id, "(x)")]);
        assert_eq!(
            pdf::inspect(&pdf::append(&old, None, vec![page()], false).unwrap(), None)
                .unwrap()
                .pages,
            2
        );
        let link = format!("<</Type/Page/Parent 2 0 R/X {id} 0 R>>");
        let old = raw(&[catalog, TREE, (3, &link), (id, "(x)")]);
        if let Err(e) = pdf::append(&old, None, vec![page()], false) {
            assert_eq!(e, Error::PdfDamaged);
        }
    }
}

#[test]
fn exports_contain_nothing_but_the_picture() {
    let clean = jpeg(&scan(false), SamplingFactor::R_4_2_0);
    let mut noted = clean[..2].to_vec();
    noted.extend(b"\xff\xfe\0\x0eSERIAL123456\xff\xe1\0\x0dExif\0\0GPS12");
    noted.extend(&clean[2..]);
    noted.extend(b"TRAILING");
    let steps = Steps::default();
    let picture = export::picture(&noted, &steps, 300, false).unwrap();
    let page = export::pdf_page(&noted, &steps, 300, export::Quality::Best, None).unwrap();
    let Picture::Jpeg { data, grey: false } = page.picture else {
        unreachable!()
    };
    assert_eq!(data, clean);
    for file in [picture, data] {
        for text in [&b"SERIAL"[..], b"GPS", b"TRAILING"] {
            assert!(!has(&file, text));
        }
        assert!(imaging::decode(&file).unwrap() == imaging::decode(&clean).unwrap());
    }
}

#[test]
fn huge_pictures_are_refused_before_they_are_read() {
    // Only the head of a file
    let head = |w: u32, h: u32| {
        let mut out = b"II*\0\x08\0\0\0\x08\0".to_vec();
        for (tag, value) in [
            (256u16, w),
            (257, h),
            (258, 8),
            (259, 1),
            (262, 1),
            (273, 8),
            (278, h),
            (279, w * h),
        ] {
            out.extend(tag.to_le_bytes());
            out.extend(b"\x04\0\x01\0\0\0");
            out.extend(value.to_le_bytes());
        }
        out.extend([0; 4]);
        out
    };
    assert_eq!(imaging::decode(&head(15_000, 12_000)), Err(Error::TooLarge));
    assert_eq!(imaging::size(&head(10_200, 14_040)), Ok((10_200, 14_040)));
}
