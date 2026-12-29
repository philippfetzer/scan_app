//! Checks that an image is complete and matches the job.
use crate::{Error, Result};
use zune_jpeg::{
    JpegDecoder,
    zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions},
};

/// How far the image may differ from the job, because the printer rounds to whole blocks.
const TOLERANCE: usize = 64;

/// Compares the dimensions in the header first, then decodes the whole image. Returns width and height.
pub fn check(d: &[u8], width: usize, height: usize) -> Result<(usize, usize)> {
    let end = d.iter().rposition(|b| *b != 0).ok_or(Error::ImageIncomplete)?;
    let d = d.get(..=end).unwrap_or_default();
    if !d.starts_with(&[0xff, 0xd8]) || !d.ends_with(&[0xff, 0xd9]) {
        return Err(Error::ImageIncomplete);
    }
    single_pass(d).ok_or(Error::ImageIncomplete)?;
    let limit = |expected: usize| expected.saturating_add(TOLERANCE);
    // Output brightness only: one byte per pixel instead of three, every colour channel is still checked
    let o = DecoderOptions::default()
        .set_strict_mode(true)
        .set_max_width(limit(width))
        .set_max_height(limit(height))
        .jpeg_set_out_colorspace(ColorSpace::Luma);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(d), o);
    decoder.decode_headers().map_err(|_| Error::ImageIncomplete)?;
    let (b, h) = decoder.dimensions().ok_or(Error::ImageIncomplete)?;
    if b.abs_diff(width) > TOLERANCE || h.abs_diff(height) > TOLERANCE {
        return Err(Error::ImageMismatch);
    }
    decoder.decode().map_err(|_| Error::ImageIncomplete)?;
    Ok((b, h))
}

/// Requires a plain image with exactly one pass, as the printer delivers it. With several passes
/// (progressive or one per colour) even a truncated image would yield a picture and go unnoticed.
fn single_pass(d: &[u8]) -> Option<()> {
    let byte = |i: usize| d.get(i).copied();
    let (mut i, mut channels) = (2, None);
    loop {
        if byte(i)? != 0xff {
            return None;
        }
        while byte(i + 1)? == 0xff {
            i += 1;
        }
        let length = usize::from(byte(i + 2)?) << 8 | usize::from(byte(i + 3)?);
        match byte(i + 1)? {
            0xc0 | 0xc1 if channels.is_none() => channels = byte(i + 9),
            0xda if channels.is_some() && channels == byte(i + 4) => {
                i += 2 + length;
                break;
            }
            0xc4 | 0xdb | 0xdd | 0xe0..=0xef | 0xfe => {}
            _ => return None,
        }
        i += 2 + length.max(2);
    }
    // Image data: 0xff is followed by a zero, a consecutively numbered restart marker or the end
    let mut marker = 0;
    loop {
        i += d.get(i..)?.iter().position(|b| *b == 0xff)?;
        match byte(i + 1)? {
            0 => i += 2,
            0xff => i += 1,
            m @ 0xd0..=0xd7 if m & 7 == marker => {
                marker = (marker + 1) & 7;
                i += 2;
            }
            0xd9 => return (i + 2 == d.len()).then_some(()),
            _ => return None,
        }
    }
}
