//! Turns PDF pages and image files into pixels for printing. Windows does the drawing.
use crate::{Error, Result, apartment::Apartment, imaging, pdf};
use image::{RgbImage, imageops};
use std::path::Path;
use windows::{
    Data::Pdf::{PdfDocument, PdfPageRenderOptions},
    Storage::Streams::{DataReader, DataWriter, InMemoryRandomAccessStream},
};

pub enum Source {
    Pdf(WindowsPdf),
    Image(Box<RgbImage>),
}

// Drop the document before uninitializing WinRT on the worker that opened it.
pub struct WindowsPdf {
    document: PdfDocument,
    _apartment: Apartment,
}

const MAX_FILE: u64 = 500 * 1024 * 1024;

impl Source {
    pub fn open(path: &Path, password: Option<&str>) -> Result<Self> {
        if std::fs::metadata(path)?.len() > MAX_FILE {
            return Err(Error::Image);
        }
        let data = std::fs::read(path)?;
        if !data
            .get(..1024.min(data.len()))
            .unwrap_or_default()
            .windows(5)
            .any(|w| w == b"%PDF-")
        {
            return Ok(Self::Image(Box::new(imaging::decode(&data)?)));
        }
        // Windows cannot open every kind of encryption, so it gets the content without protection, in memory only
        let data = match password {
            Some(p) => pdf::unprotected(&data, p)?,
            None => data,
        };
        let apartment = Apartment::enter()?;
        let stream = InMemoryRandomAccessStream::new()?;
        let writer = DataWriter::CreateDataWriter(&stream)?;
        writer.WriteBytes(&data)?;
        writer.StoreAsync()?.join()?;
        writer.FlushAsync()?.join()?;
        writer.DetachStream()?;
        stream.Seek(0)?;
        PdfDocument::LoadFromStreamAsync(&stream)
            .and_then(|r| r.join())
            .map(|document| {
                Self::Pdf(WindowsPdf {
                    document,
                    _apartment: apartment,
                })
            })
            .map_err(|_| match pdf::inspect(&data, None) {
                Err(Error::PasswordNeeded) => Error::PasswordNeeded,
                _ => Error::PdfDamaged,
            })
    }

    pub fn pages(&self) -> Result<u32> {
        match self {
            Self::Pdf(d) => Ok(d.document.PageCount()?),
            Self::Image(_) => Ok(1),
        }
    }

    /// Draws a page so that it fits the sheet. Landscape pages are turned.
    pub fn sheet(&self, page: u32, sheet: (u32, u32)) -> Result<RgbImage> {
        let mut i = match self {
            Self::Image(i) => (**i).clone(),
            Self::Pdf(d) => {
                let p = d.document.GetPage(page)?;
                let s = p.Size()?;
                let wide = s.Width > s.Height;
                let (w, h) = if wide { (sheet.1, sheet.0) } else { sheet };
                let k = (w as f32 / s.Width.max(1.0)).min(h as f32 / s.Height.max(1.0));
                let o = PdfPageRenderOptions::new()?;
                o.SetDestinationWidth(((s.Width * k).round() as u32).clamp(1, w))?;
                o.SetDestinationHeight(((s.Height * k).round() as u32).clamp(1, h))?;
                let out = InMemoryRandomAccessStream::new()?;
                let result = p.RenderWithOptionsToStreamAsync(&out, &o).and_then(|op| op.join());
                // Release the native renderer before the worker thread and its apartment exit.
                let closed = p.Close();
                result?;
                closed?;
                let size = u32::try_from(out.Size()?).map_err(|_| Error::Image)?;
                let reader = DataReader::CreateDataReader(&out.GetInputStreamAt(0)?)?;
                reader.LoadAsync(size)?.join()?;
                let mut data = vec![0u8; size as usize];
                reader.ReadBytes(&mut data)?;
                imaging::decode(&data)?
            }
        };
        if (i.width() > i.height()) != (sheet.0 > sheet.1) && i.width() != i.height() {
            i = imageops::rotate90(&i);
        }
        let k = (f64::from(sheet.0) / f64::from(i.width())).min(f64::from(sheet.1) / f64::from(i.height()));
        // `compose` scales by the resolution: choose it so that the picture just fits
        let from = 100_000;
        Ok(imaging::compose(sheet, &[(i, from)], (f64::from(from) * k) as u32))
    }
}
