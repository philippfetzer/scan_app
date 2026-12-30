//! Structure of a JPEG file: which parts belong to the picture, and how large its blocks are.

/// Marker and complete bytes of every part. A scan includes its data. What follows the end of the picture is left out.
/// `None` if the file is damaged or has no end.
fn parts(d: &[u8]) -> Option<Vec<(u8, &[u8])>> {
    if !d.starts_with(&[0xff, 0xd8]) {
        return None;
    }
    let mut all = Vec::new();
    let mut at = 2;
    loop {
        // A marker may be filled up with more bytes of this value
        while d.get(at..at + 2)? == [0xff, 0xff] {
            at += 1;
        }
        let &[0xff, marker] = d.get(at..at + 2)? else {
            return None;
        };
        match marker {
            0xd9 => return Some(all),
            0 | 1 | 0xd0..=0xd8 => return None,
            _ => {}
        }
        let &[a, b] = d.get(at + 2..at + 4)? else { return None };
        let length = usize::from(u16::from_be_bytes([a, b]));
        let mut end = at + 2 + length;
        if length < 2 || end > d.len() {
            return None;
        }
        if marker == 0xda {
            // Inside the data a marker is either masked by a zero or only divides it
            end += d
                .get(end..)?
                .windows(2)
                .position(|w| matches!(w, [0xff, m] if !matches!(m, 0 | 0xd0..=0xd7 | 0xff)))?;
        }
        all.push((marker, d.get(at..end)?));
        at = end;
    }
}

fn is_frame(marker: u8) -> bool {
    matches!(marker, 0xc0..=0xcf) && !matches!(marker, 0xc4 | 0xc8 | 0xcc)
}

/// Horizontal and vertical sampling of each colour channel
pub(crate) fn sampling(d: &[u8]) -> Option<Vec<(u32, u32)>> {
    let frame = parts(d)?.into_iter().find(|p| is_frame(p.0))?.1;
    let channels = frame.get(10..)?.as_chunks::<3>().0;
    (channels.len() == usize::from(*frame.get(9)?)).then(|| {
        let pair = |c: &[u8; 3]| (u32::from(c[1] >> 4).max(1), u32::from(c[1] & 15).max(1));
        channels.iter().map(pair).collect()
    })
}

/// The same picture without anything else that a device may write into the file: comments, properties, previews and
/// whatever follows the end. The size on paper and the description of the colours stay.
pub(crate) fn plain(d: &[u8]) -> Option<Vec<u8>> {
    let mut out = vec![0xff, 0xd8];
    for (marker, part) in parts(d)? {
        match (marker, part.get(4..)?) {
            // Without the preview that may follow
            (0xe0, [b'J', b'F', b'I', b'F', 0, rest @ ..]) if rest.len() >= 9 => {
                out.extend([0xff, 0xe0, 0, 16]);
                out.extend(part.get(4..16)?);
                out.extend([0, 0]);
            }
            (0xee, text) if text.starts_with(b"Adobe") && text.len() >= 12 => {
                out.extend([0xff, 0xee, 0, 14]);
                out.extend(part.get(4..16)?);
            }
            (0xe2, text) if text.starts_with(b"ICC_PROFILE\0") => out.extend(part),
            (0xc0..=0xcf | 0xda..=0xdd, _) => out.extend(part),
            _ => {}
        }
    }
    out.extend([0xff, 0xd9]);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_picture_stays() {
        let picture = crate::imaging::encode_jpeg(&image::DynamicImage::new_rgb8(40, 30), 80).unwrap();
        assert_eq!(plain(&picture).unwrap(), picture);
        assert_eq!(sampling(&picture).unwrap().len(), 3);
        let mut more = picture[..20].to_vec();
        for (marker, text) in [
            (0xfe, &b"SERIAL"[..]),
            (0xe1, b"Exif\0\0x"),
            (0xe2, b"MPF\0x"),
            (0xed, b"x"),
        ] {
            more.extend([0xff, marker, 0, text.len() as u8 + 2]);
            more.extend(text);
        }
        more.extend(b"\xff\xe2\0\x13ICC_PROFILE\0\x01\x01xyz");
        more.extend([0xff, 0xff]);
        more.extend(&picture[21..]);
        more.extend(b"behind the end");
        let clean = plain(&more).unwrap();
        for gone in [&b"SERIAL"[..], b"Exif", b"MPF", b"behind"] {
            assert!(!clean.windows(gone.len()).any(|w| w == gone));
        }
        assert!(clean.windows(12).any(|w| w == b"ICC_PROFILE\0"));
        assert_eq!(clean.len(), picture.len() + 21);
        // A preview inside the first part
        let mut preview = picture.clone();
        preview.splice(18..20, [1, 1, 7, 7, 7]);
        preview[5] = 19;
        assert_eq!(plain(&preview).unwrap(), picture);
        for n in 0..picture.len() {
            assert!(plain(&picture[..n]).is_none(), "{n}");
        }
    }
}
