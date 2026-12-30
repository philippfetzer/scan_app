//! Endurance check: feeds everything that reads PDFs and pictures with damaged ones, one thread per kind of file.
//! Usage: `cargo run --profile checked -p document --example parsers -- <SECONDS> [SEED]`
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use document::{
    export,
    imaging::{self, Steps},
    pdf::{self, Meta, PdfPage, Picture},
    rendering::Source,
};
use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
use std::{
    io::Cursor,
    panic::{AssertUnwindSafe, catch_unwind},
    time::{Duration, Instant},
};

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % n.max(1)
    }

    fn damage(&mut self, templates: &[Vec<u8>]) -> Vec<u8> {
        let mut b = templates[self.below(templates.len())].clone();
        for _ in 0..=self.below(5) {
            let i = self.below(b.len());
            let n = self.below(64).min(b.len() - i);
            match self.below(7) {
                0 => b[i] ^= 1 << self.below(8),
                1 => b[i] = [0, 1, 0x7f, 0x80, 0xff, b'<', b'0', b'9'][self.below(8)],
                2 => b.truncate(i.max(1)),
                3 => drop(b.drain(i..(i + n).min(b.len() - 1).max(i))),
                4 => {
                    let part = b[i..i + n].to_vec();
                    let to = self.below(b.len());
                    b.splice(to..to, part);
                }
                5 => b[i..i + n].fill(0xff),
                _ => {
                    let other = &templates[self.below(templates.len())];
                    let from = self.below(other.len());
                    b.truncate(i.max(1));
                    b.extend(&other[from..]);
                }
            }
        }
        b
    }
}

fn picture() -> RgbImage {
    RgbImage::from_fn(90, 70, |x, y| Rgb([(x * y) as u8, (x * 3) as u8, (y * 5) as u8]))
}

fn file(format: ImageFormat) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    picture().write_to(&mut out, format).unwrap();
    out.into_inner()
}

fn page() -> PdfPage {
    PdfPage {
        picture: Picture::Jpeg {
            data: imaging::encode_jpeg(&DynamicImage::ImageRgb8(picture()), 60).unwrap(),
            grey: false,
        },
        width: 90,
        height: 70,
        size: (90.0, 70.0),
        words: Vec::new(),
    }
}

fn document(password: Option<&str>) -> Vec<u8> {
    let meta = Meta {
        title: "Title",
        time: 1_800_000_000_000,
        offset: 60,
        archive: password.is_none(),
        password,
    };
    pdf::create(vec![page(), page()], &meta).unwrap()
}

type Check = (&'static str, Vec<Vec<u8>>, fn(&[u8]));

fn main() {
    let number = |n: usize| std::env::args().nth(n).and_then(|s| s.parse::<u64>().ok());
    let duration = Duration::from_secs(number(1).unwrap_or(10));
    let start = number(2).unwrap_or(0x9E37_79B9_7F4A_7C15);
    std::panic::set_hook(Box::new(|_| {}));
    let active = b"%PDF-1.4\n1 0 obj\n<</Type/Catalog/Pages 2 0 R/OpenAction<</S/JavaScript/JS(x)>>/Names<</EmbeddedFiles<</Names[(x)4 0 R]>>>>>>\nendobj\n2 0 obj\n<</Type/Pages/Kids[3 0 R]/Count 1>>\nendobj\n3 0 obj\n<</Type/Page/Parent 2 0 R/MediaBox[0 0 9 9]/Annots[<</Subtype/Link/Rect[0 0 1 1]/A 5 0 R>>]>>\nendobj\n4 0 obj\n<</Type/Filespec/F(x)/EF<</F 3 0 R>>>>\nendobj\n5 0 obj\n<</S/URI/URI(file:x)/Next[5 0 R]>>\nendobj\ntrailer\n<</Root 1 0 R/Size 6>>\n%%EOF".to_vec();
    let checks: Vec<Check> = vec![
        ("pdf", vec![document(None), active], |b| {
            if pdf::inspect(b, None).is_ok()
                && let Ok(new) = pdf::append(b, None, vec![page()], true)
            {
                assert!(!pdf::inspect(&new, None).unwrap().active);
            }
        }),
        ("pdf with password", vec![document(Some("secret"))], |b| {
            drop(pdf::append(b, Some("secret"), vec![page()], false));
        }),
        (
            "pictures",
            vec![file(ImageFormat::Jpeg), file(ImageFormat::Png), file(ImageFormat::Tiff)],
            |b| {
                if b.windows(4).any(|w| w == b"%PDF") {
                    return;
                }
                if let Ok(s) = Source::read(b.to_vec(), None) {
                    let pages = s.pages().unwrap_or(0).min(3);
                    (0..pages).for_each(|n| drop(s.sheet(n, (120, 160))));
                }
            },
        ),
        ("pages", vec![file(ImageFormat::Jpeg)], |b| {
            let masked = Steps {
                redact: vec![[0.2, 0.3, 0.4, 0.5]],
                mask_angle: 3.0,
                ..Steps::default()
            };
            let _ = export::picture(b, &masked, 300, false);
            if let Ok(new) = export::picture(b, &Steps::default(), 300, false)
                && let Ok(old) = imaging::decode(b)
            {
                assert_eq!(imaging::decode(&new).unwrap().dimensions(), old.dimensions());
            }
        }),
    ];
    let threads: Vec<_> = checks
        .into_iter()
        .zip(1u64..)
        .map(|((name, templates, action), number)| {
            std::thread::spawn(move || {
                let mut z = Rng(start ^ number.wrapping_mul(0xD6E8_FEB8_6659_FD93));
                let (mut n, mut longest, mut errors) = (0u64, Duration::ZERO, 0);
                let end = Instant::now() + duration;
                while Instant::now() < end {
                    let b = z.damage(&templates);
                    let s = Instant::now();
                    let r = catch_unwind(AssertUnwindSafe(|| action(&b)));
                    longest = longest.max(s.elapsed());
                    n += 1;
                    if r.is_err() {
                        errors += 1;
                        if errors <= 2 {
                            let hex: String = b.iter().map(|b| format!("{b:02x}")).collect();
                            println!("PANIC {name}: {hex}");
                        }
                    }
                }
                println!("{name}: {n} inputs, {errors} panics, longest {longest:?}");
                errors
            })
        })
        .collect();
    let errors: i32 = threads.into_iter().map(|t| t.join().unwrap_or(1)).sum();
    std::process::exit(i32::from(errors > 0));
}
