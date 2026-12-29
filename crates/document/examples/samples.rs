//! Writes sample PDFs for checks with other programs: `cargo run --example samples -- <FOLDER>`
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
use document::{
    export::{Quality, pdf_page},
    imaging::{Mode, Steps, encode_jpeg},
    pdf::{Meta, append, create},
};
use image::{DynamicImage, Rgb, RgbImage};

fn main() {
    let folder = std::path::PathBuf::from(std::env::args().nth(1).unwrap());
    let i = RgbImage::from_fn(620, 877, |x, y| {
        Rgb(if x / 40 % 2 == 0 && y / 30 % 3 == 0 {
            [20, 30, 90]
        } else {
            [250, 250, 245]
        })
    });
    let jpeg = encode_jpeg(&DynamicImage::ImageRgb8(i), 90).unwrap();
    let page = |mode| {
        let steps = Steps {
            mode,
            ..Steps::default()
        };
        let mut p = pdf_page(&jpeg, &steps, 75, Quality::Best, None).unwrap();
        p.words = vec![document::recognition::Word {
            text: "Contrôle".into(),
            x: 50.0,
            y: 60.0,
            width: 200.0,
            height: 30.0,
            ends_line: true,
        }];
        p
    };
    for (name, mode, archive, password) in [
        ("colour", Mode::Colour, true, None),
        ("grey", Mode::Grey, true, None),
        ("black-white", Mode::BlackWhite, true, None),
        ("password", Mode::Colour, false, Some("x")),
        ("password-unicode", Mode::Colour, false, Some("Crème-パス")),
    ] {
        let meta = Meta {
            title: "Sample",
            time: 1_798_585_200_000,
            offset: 60,
            archive,
            password,
        };
        let data = create(vec![page(mode)], &meta).unwrap();
        std::fs::write(folder.join(format!("{name}.pdf")), &data).unwrap();
        let more = append(&data, password, vec![page(Mode::Colour)], false).unwrap();
        std::fs::write(folder.join(format!("{name}-appended.pdf")), more).unwrap();
    }
}
