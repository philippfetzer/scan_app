//! Prints pages as PWG raster (PWG 5102.4) at 300 dpi. A job is sent exactly once, never again on its own.
use crate::{
    CancelToken, Error, Printer, Result,
    ipp::{self, Field, PrinterState, Status, tag},
    net::Deadline,
};
use std::time::Duration;

pub const DPI: u32 = 300;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Paper {
    A4,
    Letter,
}

impl Paper {
    /// Pixels at 300 dpi
    pub fn pixels(self) -> (usize, usize) {
        match self {
            Self::A4 => (2480, 3508),
            Self::Letter => (2550, 3300),
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::A4 => "iso_a4_210x297mm",
            Self::Letter => "na_letter_8.5x11in",
        }
    }
    fn points(self) -> (u32, u32) {
        match self {
            Self::A4 => (595, 842),
            Self::Letter => (612, 792),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrintSettings {
    pub paper: Paper,
    pub colour: bool,
    /// Two-sided, turned along the long edge
    pub duplex: bool,
    pub high_quality: bool,
}

/// Collects the pages of one job in compressed form.
pub struct Raster {
    settings: PrintSettings,
    data: Vec<u8>,
    pages: u32,
}

impl Raster {
    pub fn new(settings: PrintSettings) -> Self {
        Self {
            settings,
            data: b"RaS2".to_vec(),
            pages: 0,
        }
    }

    pub fn pages(&self) -> u32 {
        self.pages
    }

    /// Adds one page in RGB, exactly as large as the paper. `total` is the number of pages in the whole job.
    pub fn add(&mut self, rgb: &[u8], total: u32) -> Result<()> {
        let (width, height) = self.settings.paper.pixels();
        if rgb.len() != width * height * 3 {
            return Err(Error::ImageMismatch);
        }
        // Bound memory even for photographic jobs that do not compress well.
        if self.data.len() + 1796 + height * (width * 4 + 1) > 512 * 1024 * 1024 {
            return Err(Error::TooLarge);
        }
        // The printer wants the back of a sheet turned by 180 degrees
        let back = self.settings.duplex && self.pages % 2 == 1;
        let channels = if self.settings.colour { 3 } else { 1 };
        self.header(back, total);
        let mut previous: Vec<u8> = Vec::new();
        let mut repeated = 0u8;
        let mut line = Vec::with_capacity(width * channels);
        for y in 0..height {
            let row = if back { height - 1 - y } else { y };
            let row = rgb.get(row * width * 3..(row + 1) * width * 3).unwrap_or_default();
            line.clear();
            let mut push = |p: &[u8; 3]| {
                if channels == 3 {
                    line.extend(p);
                } else {
                    let [r, g, b] = p.map(u32::from);
                    line.push(((r * 299 + g * 587 + b * 114) / 1000) as u8);
                }
            };
            let pixels = row.as_chunks::<3>().0;
            if back {
                pixels.iter().rev().for_each(&mut push);
            } else {
                pixels.iter().for_each(&mut push);
            }
            if y > 0 && line == previous && repeated < 255 {
                repeated += 1;
                continue;
            }
            if y > 0 {
                self.data.push(repeated);
                pack(&previous, channels, &mut self.data);
            }
            repeated = 0;
            previous.clone_from(&line);
        }
        self.data.push(repeated);
        pack(&previous, channels, &mut self.data);
        self.pages += 1;
        Ok(())
    }

    fn header(&mut self, back: bool, total: u32) {
        let s = self.settings;
        let mut h = vec![0u8; 1796];
        let mut put = |at: usize, d: &[u8]| {
            if let Some(t) = h.get_mut(at..at + d.len()) {
                t.copy_from_slice(d);
            }
        };
        put(0, b"PwgRaster");
        put(128, b"stationery");
        put(1732, s.paper.name().as_bytes());
        let (width, height) = s.paper.pixels();
        let (point_width, point_height) = s.paper.points();
        let channels = if s.colour { 3u32 } else { 1 };
        let turned = if back { -1i32 as u32 } else { 1 };
        for (at, n) in [
            (272, u32::from(s.duplex)),
            (276, DPI),
            (280, DPI),
            (340, 1),
            (352, point_width),
            (356, point_height),
            (372, width as u32),
            (376, height as u32),
            (384, 8),
            (388, 8 * channels),
            (392, width as u32 * channels),
            // sRGB or grey with gamma 2.2
            (400, if s.colour { 19 } else { 18 }),
            (420, channels),
            (452, total),
            (456, turned),
            (460, turned),
            (480, 0xff_ffff),
            (484, if s.high_quality { 5 } else { 4 }),
        ] {
            put(at, &n.to_be_bytes());
        }
        self.data.extend(h);
    }
}

/// One line in PackBits, counted in whole pixels
fn pack(line: &[u8], channels: usize, out: &mut Vec<u8>) {
    let pixel = |i: usize| line.get(i * channels..(i + 1) * channels);
    let count = line.len() / channels;
    let mut i = 0;
    while i < count {
        let mut n = 1;
        while n < 128 && i + n < count && pixel(i + n) == pixel(i) {
            n += 1;
        }
        if n == 1 {
            while n < 128 && i + n < count && (i + n + 1 == count || pixel(i + n) != pixel(i + n + 1)) {
                n += 1;
            }
            out.push(if n == 1 { 0 } else { (257 - n) as u8 });
            out.extend(line.get(i * channels..(i + n) * channels).unwrap_or_default());
        } else {
            out.push((n - 1) as u8);
            out.extend(pixel(i).unwrap_or_default());
        }
        i += n;
    }
}

/// Refuses if the printer has no paper or cannot print right now.
pub fn check_ready(s: &Status) -> Result<()> {
    // Without paper the printer still reports "idle" and only adds the hint `media-empty-report`
    if let Some(r) = s
        .reasons
        .iter()
        .find(|r| r.starts_with("media-empty") || r.starts_with("media-needed"))
    {
        return Err(Error::PrinterReports(vec![r.clone()]));
    }
    if s.state != PrinterState::Idle || !s.accepts_jobs {
        // Hints such as low ink do not stop the printer and therefore explain nothing
        let serious: Vec<String> = s
            .reasons
            .iter()
            .filter(|r| !r.ends_with("-report") && !r.ends_with("-warning"))
            .cloned()
            .collect();
        return Err(if serious.is_empty() {
            Error::Busy
        } else {
            Error::PrinterReports(serious)
        });
    }
    Ok(())
}

pub(crate) fn send_job(
    printer: &Printer,
    more: &[Field],
    data: &[u8],
    limit: Duration,
    cancel: &CancelToken,
) -> Result<Option<i32>> {
    // No cancelling after the first byte: a half-sent job would leave an unclear state
    match ipp::request(
        printer,
        0x0002,
        more,
        data,
        &Deadline::new(Duration::from_secs(15), cancel),
        &Deadline::fixed(limit),
    ) {
        Ok(r) if r.status < 0x0100 => r.integer("job-id").filter(|n| *n > 0).map(Some).ok_or(Error::ReplyLost),
        Ok(r) if r.status == 0x0507 => Err(Error::Busy),
        Ok(r) => Err(Error::Rejected(r.status)),
        Err(m) => Err(match m.error {
            f @ Error::Rejected(_) => f,
            _ if m.sent => Error::ReplyLost,
            f => f,
        }),
    }
}

/// Sends the job once and returns its number. After [`Error::ReplyLost`] it may be printing anyway.
pub fn print(printer: &Printer, raster: &Raster, cancel: &CancelToken) -> Result<Option<i32>> {
    check_ready(&ipp::status(printer, cancel)?)?;
    let s = raster.settings;
    let quality = if s.high_quality { 5i32 } else { 4 }.to_be_bytes();
    let more: [Field; 8] = [
        (tag::NAME, "requesting-user-name", b"me-scan"),
        // No document names on the network
        (tag::NAME, "job-name", b"Me.Scan"),
        (tag::MIME_TYPE, "document-format", b"image/pwg-raster"),
        ipp::JOB_ATTRIBUTES,
        (tag::KEYWORD, "media", s.paper.name().as_bytes()),
        (
            tag::KEYWORD,
            "sides",
            if s.duplex { b"two-sided-long-edge" } else { b"one-sided" },
        ),
        (tag::ENUM, "print-quality", &quality),
        (
            tag::KEYWORD,
            "print-color-mode",
            if s.colour { b"color" } else { b"monochrome" },
        ),
    ];
    // The printer accepts large jobs only as fast as it prints
    let limit = Duration::from_secs(120 + 60 * u64::from(raster.pages));
    send_job(printer, &more, &raster.data, limit, cancel)
}

/// Success means the device confirmed cancellation, not just receipt of the request.
pub fn cancel_job(printer: &Printer, number: i32) -> Result<()> {
    let more: [Field; 2] = [
        (tag::INTEGER, "job-id", &number.to_be_bytes()),
        (tag::NAME, "requesting-user-name", b"me-scan"),
    ];
    let deadline = Deadline::fixed(Duration::from_secs(15));
    match ipp::request(printer, 0x0008, &more, &[], &deadline, &deadline) {
        Ok(r) if r.status < 0x0100 => {
            // Use a fresh token. The token for the running job is already cancelled.
            match ipp::job_state(printer, number, &CancelToken::new())? {
                ipp::JobState::Cancelled => Ok(()),
                _ => Err(Error::ReplyLost),
            }
        }
        Ok(r) => Err(Error::Rejected(r.status)),
        Err(m) => Err(m.error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unpack(d: &[u8], width: usize, height: usize, channels: usize) -> Vec<u8> {
        let (mut i, mut out) = (0, Vec::new());
        while out.len() < width * height * channels {
            let repeat = d[i] as usize + 1;
            i += 1;
            let mut line = Vec::new();
            while line.len() < width * channels {
                let n = d[i] as usize;
                i += 1;
                if n < 128 {
                    for _ in 0..=n {
                        line.extend(&d[i..i + channels]);
                    }
                    i += channels;
                } else {
                    line.extend(&d[i..i + (257 - n) * channels]);
                    i += (257 - n) * channels;
                }
            }
            (0..repeat).for_each(|_| out.extend(&line));
        }
        assert_eq!(i, d.len());
        out
    }

    #[test]
    fn raster_is_lossless_and_turns_the_back() {
        let settings = PrintSettings {
            paper: Paper::A4,
            colour: true,
            duplex: true,
            high_quality: false,
        };
        let (w, h) = Paper::A4.pixels();
        let page: Vec<u8> = (0..w * h * 3)
            .map(|i| {
                if (i / 3 / w) % 40 < 20 {
                    255
                } else {
                    (i / 7 % 251) as u8
                }
            })
            .collect();
        for back in [false, true] {
            let mut r = Raster::new(settings);
            r.pages = u32::from(back);
            r.add(&page, 2).unwrap();
            let got = unpack(&r.data[4 + 1796..], w, h, 3);
            let mut want = page.clone();
            if back {
                want.reverse();
                want.as_chunks_mut::<3>().0.iter_mut().for_each(|p| p.reverse());
            }
            assert!(got == want, "{back}");
        }
        assert_eq!(Raster::new(settings).add(&page[3..], 1), Err(Error::ImageMismatch));
    }
}
