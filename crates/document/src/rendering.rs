//! Turns PDF pages and image files into pixels for printing. Windows does the drawing.
use crate::{Error, Result, apartment::Apartment, guard, imaging, pdf};
use image::{RgbImage, imageops};
use std::{borrow::Cow, cell::RefCell, path::Path};
use windows::{
    Data::Pdf::{PdfDocument, PdfPageRenderOptions},
    Storage::Streams::{DataReader, DataWriter, InMemoryRandomAccessStream},
};

pub enum Source {
    Pdf(WindowsPdf),
    Image(Box<RgbImage>),
    Tiff(Tiff),
}

/// A TIFF file with several pages, for example from a fax or another scanner
pub struct Tiff {
    data: RefCell<Vec<u8>>,
    /// Where each page is described, as written in the file
    pages: Vec<Vec<u8>>,
}

impl Tiff {
    /// Pages of a TIFF file, without previews of the same page. `None` if the list of pages is damaged: printing only the
    /// readable ones would look like success.
    fn pages(data: &[u8]) -> Option<Vec<Vec<u8>>> {
        let little = match data.get(..4)? {
            b"II*\0" | b"II+\0" => true,
            b"MM\0*" | b"MM\0+" => false,
            _ => return Some(Vec::new()),
        };
        let number = |at: usize, n: usize| -> Option<usize> {
            let bytes = data.get(at..at.checked_add(n)?)?;
            let join = |v: usize, b: &u8| v << 8 | usize::from(*b);
            Some(if little {
                bytes.iter().rev().fold(0, join)
            } else {
                bytes.iter().fold(0, join)
            })
        };
        // The second format has wider numbers, for files above 4 GB
        let big = number(2, 2)? == 43;
        let (first, wide, count, entry) = if big { (8, 8, 8, 20) } else { (4, 4, 2, 12) };
        let mut pages: Vec<Vec<u8>> = Vec::new();
        let mut link = first;
        // Damaged files can lead in circles
        for _ in 0..MAX_TIFF {
            let at = number(link, wide)?;
            if at == 0 {
                break;
            }
            let entries = number(at, count)?.min(4096);
            let preview = (0..entries).any(|k| {
                let e = at + count + k * entry;
                number(e, 2) == Some(254) && number(e + entry - wide, wide).is_some_and(|v| v & 1 == 1)
            });
            if !preview {
                pages.push(data.get(link..link + wide)?.to_vec());
            }
            link = at.checked_add(count + entries * entry)?;
        }
        Some(pages)
    }

    /// Where the file says at which place its first page is described
    fn start(link: &[u8]) -> usize {
        if link.len() == 8 { 8 } else { 4 }
    }

    /// The image library only reads the first page, so that is where the file is made to point.
    fn page(&self, n: u32) -> Result<RgbImage> {
        let mut data = self.data.borrow_mut();
        let page = self.pages.get(n as usize).ok_or(Error::NotFound)?;
        let start = Self::start(page);
        data.get_mut(start..start + page.len())
            .ok_or(Error::Image)?
            .copy_from_slice(page);
        imaging::decode(&data)
    }
}

// Drop the document before uninitializing WinRT on the worker that opened it.
pub struct WindowsPdf {
    document: PdfDocument,
    _apartment: Apartment,
}

const MAX_FILE: u64 = 500 * 1024 * 1024;
/// More pages than can be printed at once
const MAX_TIFF: usize = 1000;

impl Source {
    pub fn open(path: &Path, password: Option<&str>) -> Result<Self> {
        if std::fs::metadata(path)?.len() > MAX_FILE {
            return Err(Error::TooLarge);
        }
        Self::read(std::fs::read(path)?, password)
    }

    pub fn read(data: Vec<u8>, password: Option<&str>) -> Result<Self> {
        if !data
            .get(..1024.min(data.len()))
            .unwrap_or_default()
            .windows(5)
            .any(|w| w == b"%PDF-")
        {
            let pages = Tiff::pages(&data).ok_or(Error::Image)?;
            // The only page may come after a preview, and then it is not the first one in the file
            let simple = match pages.as_slice() {
                [] => true,
                [page] => data.get(Tiff::start(page)..).is_some_and(|d| d.starts_with(page)),
                _ => false,
            };
            return Ok(if simple {
                Self::Image(Box::new(imaging::decode(&data)?))
            } else {
                let data = RefCell::new(data);
                Self::Tiff(Tiff { data, pages })
            });
        }
        // Windows cannot open every kind of encryption, so it gets the content without protection, in memory only
        let data = match password {
            Some(p) => {
                guard::probe(&data, password)?;
                pdf::unprotected(&data, p)?
            }
            None => data,
        };
        let apartment = Apartment::enter()?;
        // Everything else from Windows has to be released before the apartment, also if this fails
        let document = (|| {
            let stream = InMemoryRandomAccessStream::new()?;
            let writer = DataWriter::CreateDataWriter(&stream)?;
            writer.WriteBytes(&data)?;
            writer.StoreAsync()?.join()?;
            writer.FlushAsync()?.join()?;
            writer.DetachStream()?;
            stream.Seek(0)?;
            Ok(PdfDocument::LoadFromStreamAsync(&stream).and_then(|r| r.join()))
        })()
        .map_err(|e: windows::core::Error| Error::from(e))?;
        match document {
            Ok(document) => Ok(Self::Pdf(WindowsPdf {
                document,
                _apartment: apartment,
            })),
            Err(_) => Err(match guard::probe(&data, None).and_then(|()| pdf::load(&data, None)) {
                Err(e @ (Error::PasswordNeeded | Error::TooLarge)) => e,
                _ => Error::PdfDamaged,
            }),
        }
    }

    pub fn pages(&self) -> Result<u32> {
        match self {
            Self::Pdf(d) => Ok(d.document.PageCount()?),
            Self::Image(_) => Ok(1),
            Self::Tiff(t) => Ok(t.pages.len() as u32),
        }
    }

    /// Draws a page so that it fits the sheet. Landscape pages are turned.
    pub fn sheet(&self, page: u32, sheet: (u32, u32)) -> Result<RgbImage> {
        let mut i = match self {
            Self::Image(i) => Cow::Borrowed(&**i),
            Self::Tiff(t) => Cow::Owned(t.page(page)?),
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
                Cow::Owned(imaging::decode(&data)?)
            }
        };
        // Large pictures are reduced before anything else needs a copy of them
        let edge = sheet.0.max(sheet.1);
        if i.width().max(i.height()) > edge {
            i = Cow::Owned(imaging::reduced(&i, edge));
        }
        if (i.width() > i.height()) != (sheet.0 > sheet.1) && i.width() != i.height() {
            i = Cow::Owned(imageops::rotate90(&*i));
        }
        let k = (f64::from(sheet.0) / f64::from(i.width())).min(f64::from(sheet.1) / f64::from(i.height()));
        // `compose` scales by the resolution: choose it so that the picture just fits
        let from = 100_000;
        Ok(imaging::compose(
            sheet,
            &[(i.into_owned(), from)],
            (f64::from(from) * k) as u32,
        ))
    }
}
