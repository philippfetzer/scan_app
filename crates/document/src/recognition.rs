//! Text recognition with the engine built into Windows. Runs entirely on this PC.
use crate::{Error, Result, imaging};
use image::RgbImage;
use windows::{
    Globalization::Language,
    Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap},
    Media::Ocr::OcrEngine,
    Storage::Streams::DataWriter,
    core::HSTRING,
};

/// Position in pixels of the image that was passed in
#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    /// Last word of its line
    pub ends_line: bool,
}

/// Language tags such as `de-DE` that are installed on this PC
pub fn languages() -> Vec<String> {
    OcrEngine::AvailableRecognizerLanguages()
        .into_iter()
        .flatten()
        .filter_map(|l| Some(l.LanguageTag().ok()?.to_string_lossy()))
        .collect()
}

/// Larger text is recognised just as well at 300 dpi, and Windows limits the size.
pub(crate) const MAX_EDGE: u32 = 4200;

pub fn recognise(i: &RgbImage, language: &str) -> Result<Vec<Word>> {
    let engine = Language::CreateLanguage(&HSTRING::from(language))
        .and_then(|l| OcrEngine::TryCreateFromLanguage(&l))
        .map_err(|_| Error::NoRecognition)?;
    let edge = MAX_EDGE.min(OcrEngine::MaxImageDimension()?);
    let reduced = (i.width().max(i.height()) > edge).then(|| imaging::reduced(i, edge));
    let small = reduced.as_ref().unwrap_or(i);
    let (w, h) = small.dimensions();
    // The engine refuses tiny pictures
    if w < 40 || h < 40 {
        return Ok(Vec::new());
    }
    let grey = image::imageops::grayscale(small);
    drop(reduced);
    let writer = DataWriter::new()?;
    writer.WriteBytes(grey.as_raw())?;
    drop(grey);
    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
        &writer.DetachBuffer()?,
        BitmapPixelFormat::Gray8,
        w.cast_signed(),
        h.cast_signed(),
    )?;
    let k = i.width() as f32 / w as f32;
    let ky = i.height() as f32 / h as f32;
    let mut out: Vec<Word> = Vec::new();
    for line in engine.RecognizeAsync(&bitmap)?.join()?.Lines()? {
        for word in line.Words()? {
            let r = word.BoundingRect()?;
            out.push(Word {
                text: word
                    .Text()?
                    .to_string_lossy()
                    .chars()
                    .filter(|c| !c.is_control())
                    .collect(),
                x: r.X * k,
                y: r.Y * ky,
                width: r.Width * k,
                height: r.Height * ky,
                ends_line: false,
            });
        }
        if let Some(w) = out.last_mut() {
            w.ends_line = true;
        }
    }
    out.retain(|w| !w.text.trim().is_empty());
    Ok(out)
}
