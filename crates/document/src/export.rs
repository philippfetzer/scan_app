//! From session pages to files: size, text and name suggestions.
use crate::{
    Result, hiding,
    imaging::{self, Mode, Steps},
    jpeg,
    pdf::{PdfPage, Picture},
    recognition::{self, Word},
};
use image::{DynamicImage, RgbImage};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Quality {
    Small,
    #[default]
    Medium,
    /// Untouched pages keep the picture exactly as the printer sent it
    Best,
}

impl Quality {
    fn limits(self) -> (u32, u8) {
        match self {
            Self::Small => (150, 60),
            Self::Medium => (200, 78),
            Self::Best => (1200, 92),
        }
    }
}

/// Page with all steps in full resolution
pub fn finished(original: &[u8], steps: &Steps) -> Result<RgbImage> {
    let mut i = imaging::decode(original)?;
    hiding::hide(&mut i, steps, original);
    Ok(imaging::render(i, steps, true))
}

/// File name suggestions only need readable text. Never reduce before clearing a redaction,
/// and keep full detail when a crop selects a small part of the glass.
pub fn suggestion_words(original: &[u8], steps: &Steps, language: &str) -> Result<Vec<Word>> {
    let page = if steps.redact.is_empty() && steps.crop.is_none() {
        imaging::render(imaging::decode_reduced(original, recognition::MAX_EDGE)?, steps, true)
    } else {
        finished(original, steps)?
    };
    recognition::recognise(&page, language)
}

fn scaled(i: RgbImage, dpi: u32, target: u32) -> RgbImage {
    if target >= dpi {
        return i;
    }
    let long = u64::from(i.width().max(i.height())) * u64::from(target) / u64::from(dpi.max(1));
    imaging::shrink(i, long.max(1) as u32)
}

/// Prepares one page. `language` switches text recognition on.
pub fn pdf_page(original: &[u8], steps: &Steps, dpi: u32, quality: Quality, language: Option<&str>) -> Result<PdfPage> {
    let (target, jpeg) = quality.limits();
    let full = finished(original, steps)?;
    let (fw, fh) = full.dimensions();
    let points = |n: u32| n as f32 * 72.0 / dpi.max(1) as f32;
    let size = (points(fw), points(fh));
    let mut words = match language {
        Some(l) => recognition::recognise(&full, l)?,
        None => Vec::new(),
    };
    if quality == Quality::Best
        && let Some((data, grey)) = untouched(original, steps)
    {
        return Ok(PdfPage {
            picture: Picture::Jpeg { data, grey },
            width: fw,
            height: fh,
            size,
            words,
        });
    }
    // Black and white stays sharp and small enough at 300 dpi
    let target = if steps.mode == Mode::BlackWhite {
        target.max(300)
    } else {
        target
    };
    let small = scaled(full, dpi, target);
    let (width, height) = small.dimensions();
    let k = width as f32 / fw.max(1) as f32;
    let ky = height as f32 / fh.max(1) as f32;
    for w in &mut words {
        w.x *= k;
        w.y *= ky;
        w.width *= k;
        w.height *= ky;
    }
    let picture = match steps.mode {
        Mode::BlackWhite => Picture::Bits(
            small
                .rows()
                .flat_map(|row| {
                    let bits: Vec<bool> = row.map(|p| p.0[0] >= 128).collect();
                    bits.chunks(8)
                        .map(|c| c.iter().enumerate().fold(0u8, |b, (i, v)| b | u8::from(*v) << (7 - i)))
                        .collect::<Vec<_>>()
                })
                .collect(),
        ),
        Mode::Grey => Picture::Jpeg {
            data: imaging::encode_jpeg(
                &DynamicImage::ImageLuma8(DynamicImage::ImageRgb8(small).into_luma8()),
                jpeg,
            )?,
            grey: true,
        },
        Mode::Colour => Picture::Jpeg {
            data: imaging::encode_jpeg(&DynamicImage::ImageRgb8(small), jpeg)?,
            grey: false,
        },
    };
    Ok(PdfPage {
        picture,
        width,
        height,
        size,
        words,
    })
}

/// The scan as it is, without what does not belong to the picture, and whether it is grey. `None` if the page was edited
/// or the file is not an ordinary JPEG.
fn untouched(original: &[u8], steps: &Steps) -> Option<(Vec<u8>, bool)> {
    if !steps.is_original() {
        return None;
    }
    let channels = jpeg::sampling(original)?.len();
    if !matches!(channels, 1 | 3) {
        return None;
    }
    Some((jpeg::plain(original)?, channels == 1))
}

/// Page as an image file. A JPEG knows its size on paper.
pub fn picture(original: &[u8], steps: &Steps, dpi: u32, png: bool) -> Result<Vec<u8>> {
    if !png && let Some((data, _)) = untouched(original, steps) {
        return Ok(imaging::with_resolution(data, dpi));
    }
    let i = DynamicImage::ImageRgb8(finished(original, steps)?);
    if png {
        let mut out = std::io::Cursor::new(Vec::new());
        i.write_to(&mut out, image::ImageFormat::Png)?;
        Ok(out.into_inner())
    } else {
        Ok(imaging::with_resolution(imaging::encode_jpeg(&i, 92)?, dpi))
    }
}

/// File names from the recognised text: date in the form 2026-12-29 plus the largest line at the top.
/// Ambiguous dates such as 03/04/2026 yield both readings.
pub fn name_suggestions(words: &[Word]) -> Vec<String> {
    let mut lines: Vec<(f32, String)> = Vec::new();
    let mut line: Vec<&Word> = Vec::new();
    for w in words {
        line.push(w);
        if w.ends_line {
            let height = line.iter().map(|w| w.height).sum::<f32>() / line.len().max(1) as f32;
            let text = line.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
            lines.push((height, text));
            line.clear();
        }
    }
    let dates: Vec<String> = lines
        .iter()
        .map(|l| dates(&l.1))
        .find(|d| !d.is_empty())
        .unwrap_or_default();
    let title = lines
        .iter()
        .take(12)
        .filter(|(_, t)| t.chars().filter(|c| c.is_alphabetic()).count() >= 4)
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, t)| crate::files::clean_name(&t.chars().take(50).collect::<String>()));
    let mut out: Vec<String> = match (&title, dates.is_empty()) {
        (Some(t), false) => dates.iter().map(|d| format!("{d} {t}")).collect(),
        (None, false) => dates.clone(),
        _ => Vec::new(),
    };
    out.extend(title);
    out.truncate(3);
    out
}

fn dates(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut parts: Vec<(u32, usize, Option<char>)> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let digits: String = chars.iter().skip(i).take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() {
            i += 1;
            continue;
        }
        i += digits.len();
        let mut next = chars.get(i).copied();
        // OCR likes to put a space after the separator
        while next.is_some_and(|c| ".-/\u{5e74}\u{6708}\u{b144}\u{c6d4}".contains(c)) && chars.get(i + 1) == Some(&' ')
        {
            i += 1;
        }
        if next == Some(' ') {
            next = None;
        }
        parts.push((digits.parse().unwrap_or(u32::MAX), digits.len(), next));
    }
    let valid = |y: u32, m: u32, d: u32| {
        let days = match m {
            2 if y.is_multiple_of(4) && (!y.is_multiple_of(100) || y.is_multiple_of(400)) => 29,
            2 => 28,
            4 | 6 | 9 | 11 => 30,
            1..=12 => 31,
            _ => 0,
        };
        ((1950..2100).contains(&y) && (1..=days).contains(&d)).then(|| format!("{y:04}-{m:02}-{d:02}"))
    };
    for w in parts.windows(3) {
        let [(a, la, s1), (b, lb, s2), (c, lc, _)] = w else {
            continue;
        };
        let (Some(s1), Some(s2)) = (*s1, *s2) else { continue };
        let year_first = *la == 4 && *lb <= 2 && *lc <= 2;
        let asian = "\u{5e74}\u{b144}".contains(s1) && "\u{6708}\u{c6d4}".contains(s2);
        if year_first
            && (asian || (s1 == s2 && ".-/".contains(s1)))
            && let Some(d) = valid(*a, *b, *c)
        {
            return vec![d];
        }
        if *la <= 2 && *lb <= 2 && *lc == 4 && s1 == s2 && ".-/".contains(s1) {
            let day_first = valid(*c, *b, *a);
            // With dots or dashes the day always comes first, with slashes it depends on the country
            let month_first = if s1 == '/' && a != b { valid(*c, *a, *b) } else { None };
            if day_first.is_some() || month_first.is_some() {
                return day_first.into_iter().chain(month_first).collect();
            }
        }
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_found_but_never_guessed() {
        assert_eq!(dates("Datum: 29.12.2026"), ["2026-12-29"]);
        assert_eq!(dates("Datum 29. 12. 2026 Seite 1"), ["2026-12-29"]);
        assert_eq!(dates("2026-12-29"), ["2026-12-29"]);
        assert_eq!(dates("2026\u{5e74}12\u{6708}29\u{65e5}"), ["2026-12-29"]);
        assert_eq!(dates("03/04/2026"), ["2026-04-03", "2026-03-04"]);
        assert_eq!(dates("12/29/2026"), ["2026-12-29"]);
        assert!(dates("29.02.2026").is_empty());
        assert!(dates("2026-04-31").is_empty());
        assert_eq!(dates("31.04.2026 29.02.2024"), ["2024-02-29"]);
        for none in ["", "1.2.3", "99.99.2026", "Tel. 0221 123 456", "12345.67.8901"] {
            assert!(dates(none).is_empty(), "{none}");
        }
    }
}
