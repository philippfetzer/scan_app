//! Page clean-up. The original never changes: [`render`] always starts from it and applies the steps in a fixed order.
pub use crate::hiding::hide_reduced;
use crate::{Error, Result};
use image::{DynamicImage, GrayImage, ImageDecoder, ImageReader, Rgb, RgbImage, imageops};
use serde::{Deserialize, Serialize};
use std::io::Cursor;

/// The scanner delivers at most 10200 x 14040 pixels at 1200 dpi.
const MAX_EDGE: u32 = 16_000;
const MAX_PIXELS: u64 = 150_000_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    #[default]
    Colour,
    Grey,
    BlackWhite,
}

/// Left, top, right, bottom as fractions of the turned page
pub type Frame = [f32; 4];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Steps {
    /// Quarter turns clockwise
    pub turns: u8,
    /// Degrees clockwise
    pub angle: f32,
    /// Additional room on every side, as share of the longer edge. A page that is turned further needs it to keep its
    /// corners. Independent of the angle, so that frames stay in place while the user corrects it.
    pub margin: f32,
    pub crop: Option<Frame>,
    pub redact: Vec<Frame>,
    /// Orientation when the masks were placed. Changing angle must not move pixels under the masks.
    pub mask_angle: f32,
    /// White background, no shadows
    pub clean: bool,
    /// -100 to 100
    pub brightness: i32,
    pub contrast: i32,
    pub mode: Mode,
}

impl Default for Steps {
    fn default() -> Self {
        Self {
            turns: 0,
            angle: 0.0,
            margin: 0.0,
            crop: None,
            redact: Vec::new(),
            mask_angle: 0.0,
            clean: false,
            brightness: 0,
            contrast: 0,
            mode: Mode::Colour,
        }
    }
}

impl Steps {
    pub fn is_original(&self) -> bool {
        *self == Self::default()
    }
}

fn reader(d: &[u8]) -> Result<impl ImageDecoder + '_> {
    let mut r = ImageReader::new(Cursor::new(d)).with_guessed_format()?;
    let mut l = image::Limits::default();
    l.max_image_width = Some(MAX_EDGE);
    l.max_image_height = Some(MAX_EDGE);
    // Four bytes for every pixel and a little more
    l.max_alloc = Some(MAX_PIXELS * 4 + (64 << 20));
    r.limits(l);
    let d = r.into_decoder()?;
    let (w, h) = d.dimensions();
    check_size(w, h)?;
    Ok(d)
}

pub(crate) fn check_size(w: u32, h: u32) -> Result<()> {
    if w == 0 || h == 0 {
        return Err(Error::Image);
    }
    if w.max(h) > MAX_EDGE || u64::from(w) * u64::from(h) > MAX_PIXELS {
        return Err(Error::TooLarge);
    }
    Ok(())
}

pub fn size(d: &[u8]) -> Result<(u32, u32)> {
    Ok(reader(d)?.dimensions())
}

/// Decodes any supported image. Transparent areas become white.
pub fn decode(d: &[u8]) -> Result<RgbImage> {
    let i = DynamicImage::from_decoder(reader(d)?)?;
    if !i.color().has_alpha() {
        return Ok(i.into_rgb8());
    }
    let rgba = i.into_rgba8();
    Ok(RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0;
        let over = |c: u8| ((u32::from(c) * u32::from(a) + 255 * (255 - u32::from(a))) / 255) as u8;
        Rgb([over(r), over(g), over(b)])
    }))
}

/// Decodes an image so that the longer edge has at most `edge` pixels.
///
/// Windows already shrinks a JPEG while decoding it. A page at 1200 dpi would otherwise need 400 MB for a moment.
pub fn decode_reduced(d: &[u8], edge: u32) -> Result<RgbImage> {
    let (w, h) = size(d)?;
    // Two steps, because only `reduced` weighs every pixel equally, and the detection of edges relies on that
    let halves = (0..3).rev().find(|n| w.max(h) >> n >= edge.max(1)).unwrap_or(0);
    if halves > 0
        && d.starts_with(&[0xff, 0xd8])
        && let Ok(i) = decode_jpeg(d, w.div_ceil(1 << halves), h.div_ceil(1 << halves))
    {
        return Ok(shrink(i, edge));
    }
    Ok(shrink(decode(d)?, edge))
}

fn decode_jpeg(d: &[u8], w: u32, h: u32) -> Result<RgbImage> {
    use windows::Win32::{Graphics::Imaging::*, System::Com::*};
    let _apartment = crate::apartment::Apartment::enter()?;
    let mut out = RgbImage::new(w, h);
    // SAFETY: `d` and `out` outlive all objects, and the sizes passed on belong to `out`.
    unsafe {
        let factory: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let stream = factory.CreateStream()?;
        stream.InitializeFromMemory(d)?;
        let decoder = factory.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?;
        let scaler = factory.CreateBitmapScaler()?;
        scaler.Initialize(&decoder.GetFrame(0)?, w, h, WICBitmapInterpolationModeFant)?;
        let converter = factory.CreateFormatConverter()?;
        converter.Initialize(
            &scaler,
            &GUID_WICPixelFormat24bppRGB,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;
        converter.CopyPixels(std::ptr::null(), w * 3, &mut out)?;
    }
    Ok(out)
}

/// Shrinks so that the longer edge has at most `edge` pixels.
pub fn shrink(i: RgbImage, edge: u32) -> RgbImage {
    if i.width().max(i.height()) <= edge {
        return i;
    }
    reduced(&i, edge)
}

/// Avoid a second full-resolution allocation when only a preview is needed.
///
/// Every new pixel is the exact mean of the area it covers. `imageops::thumbnail` rounds the areas to whole pixels, so
/// some rows and columns keep more noise than others, which looks like faint lines to the detection of edges.
pub fn reduced(i: &RgbImage, edge: u32) -> RgbImage {
    let (w, h) = i.dimensions();
    let long = w.max(h);
    if long <= edge || w == 0 || h == 0 {
        return i.clone();
    }
    let scale = |v: u32| ((u64::from(v) * u64::from(edge) + u64::from(long) / 2) / u64::from(long)).max(1) as u32;
    let mut out = RgbImage::new(scale(w), scale(h));
    // First and last source pixel of each new one, with the share of both
    let split = |old: u32, new: u32| -> Vec<(usize, usize, f32, f32)> {
        let k = f64::from(old) / f64::from(new);
        (0..new)
            .map(|n| {
                let (a, b) = (f64::from(n) * k, f64::from(n + 1) * k);
                let (first, last) = (a as usize, ((b - 1e-6) as usize).min(old as usize - 1));
                (first, last, (first as f64 + 1.0 - a) as f32, (b - last as f64) as f32)
            })
            .collect()
    };
    let (columns, rows) = (split(w, out.width()), split(h, out.height()));
    let part = w as f32 / out.width() as f32 * (h as f32 / out.height() as f32);
    let stride = w as usize * 3;
    let raw = i.as_raw().as_slice();
    let line = out.width() as usize * 3;
    in_rows(&mut out, line, (w as usize) * (h as usize), |y, target| {
        let Some((first, last, start, end)) = rows.get(y).copied() else {
            return;
        };
        let mut sum = vec![0f32; stride];
        for n in first..=last {
            let k = if n == first {
                start
            } else if n == last {
                end
            } else {
                1.0
            };
            for (s, v) in sum.iter_mut().zip(raw.get(n * stride..).unwrap_or_default()) {
                *s += f32::from(*v) * k;
            }
        }
        for (pixel, (first, last, start, end)) in target.as_chunks_mut::<3>().0.iter_mut().zip(&columns) {
            let mut total = [0f32; 3];
            for (n, p) in sum
                .get(first * 3..last * 3 + 3)
                .unwrap_or_default()
                .as_chunks::<3>()
                .0
                .iter()
                .enumerate()
            {
                let k = if n == 0 {
                    *start
                } else if n == last - first {
                    *end
                } else {
                    1.0
                };
                total.iter_mut().zip(p).for_each(|(t, v)| *t += v * k);
            }
            pixel
                .iter_mut()
                .zip(total)
                .for_each(|(p, t)| *p = (t / part + 0.5) as u8);
        }
    });
    out
}

/// Fills an image row by row, shared between the processor cores. `effort` is the number of pixels to read or write.
fn in_rows(out: &mut RgbImage, line: usize, effort: usize, row: impl Fn(usize, &mut [u8]) + Sync) {
    // Small pictures are done before the threads have started
    let cores = if effort < 200_000 {
        1
    } else {
        std::thread::available_parallelism().map_or(1, |n| n.get().min(16))
    };
    let rows = (out.height() as usize).div_ceil(cores).max(1);
    let row = &row;
    std::thread::scope(|s| {
        for (n, part) in out.chunks_mut(rows * line).enumerate() {
            let mut work = move || {
                for (y, line) in part.chunks_exact_mut(line).enumerate() {
                    row(n * rows + y, line);
                }
            };
            if cores == 1 {
                work();
            } else {
                s.spawn(work);
            }
        }
    });
}

pub fn encode_jpeg(i: &DynamicImage, quality: u8) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    // `encode_image` would always write three channels
    i.write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality))?;
    Ok(out)
}

/// Writes the resolution into the header of a JPEG, so that other programs show it in its real size. The picture itself
/// stays untouched. Files without a readable header are returned as they are.
pub fn with_resolution(mut jpeg: Vec<u8>, dpi: u32) -> Vec<u8> {
    let [a, b] = (dpi.min(u32::from(u16::MAX)) as u16).to_be_bytes();
    // Unit (1 is dots per inch), then both directions
    let density = [1, a, b, a, b];
    match jpeg.get(..11) {
        Some([0xff, 0xd8, 0xff, 0xe0, _, _, b'J', b'F', b'I', b'F', 0]) => {
            if let Some(old) = jpeg.get_mut(13..18) {
                old.copy_from_slice(&density);
            }
        }
        // Adobe's own header describes the colours differently, a second one could change them
        Some([0xff, 0xd8, 0xff, next, ..]) if *next != 0xee => {
            let mut header = vec![0xff, 0xe0, 0, 16, b'J', b'F', b'I', b'F', 0, 1, 2];
            header.extend(density);
            header.extend([0, 0]);
            jpeg.splice(2..2, header);
        }
        _ => {}
    }
    jpeg
}

/// The page with all steps. `crop` is left out while the user is still moving the frame.
pub fn render(mut i: RgbImage, s: &Steps, crop: bool) -> RgbImage {
    i = match s.turns % 4 {
        1 => imageops::rotate90(&i),
        2 => {
            // Reverse whole RGB pixels, leaving the colour channels in their original order.
            let pixels = i.width() as usize * i.height() as usize;
            if let Some(raw) = i.get_mut(..pixels * 3) {
                raw.as_chunks_mut::<3>().0.reverse();
            }
            i
        }
        3 => imageops::rotate270(&i),
        _ => i,
    };
    let continue_edge = s.clean || s.mode == Mode::BlackWhite;
    let margin = room(i.dimensions(), s.margin);
    let mut frame = s.crop.filter(|_| crop);
    let anchor = if s.redact.is_empty() { s.angle } else { s.mask_angle };
    if turns(anchor) || margin > 0 {
        let canvas = (i.width() + 2 * margin, i.height() + 2 * margin);
        // Without masks only the part inside of the frame has to be calculated
        let area = match frame {
            Some(f) if s.redact.is_empty() => {
                frame = None;
                pixels(f, canvas)
            }
            _ => (0, 0, canvas.0, canvas.1),
        };
        i = turn(
            &i,
            if turns(anchor) { anchor } else { 0.0 },
            margin,
            area,
            continue_edge,
        );
    }
    // Before everything else, so that the hidden content cannot influence the rest. In a file it is gone already, see
    // [`crate::hiding`].
    for f in &s.redact {
        let (x, y, w, h) = pixels(*f, i.dimensions());
        for y in y..y + h {
            for x in x..x + w {
                i.put_pixel(x, y, Rgb([0, 0, 0]));
            }
        }
    }
    if turns(s.angle - anchor) {
        let all = (0, 0, i.width(), i.height());
        i = turn(&i, s.angle - anchor, 0, all, continue_edge);
    }
    if let Some(f) = frame {
        let (x, y, w, h) = pixels(f, i.dimensions());
        i = imageops::crop_imm(&i, x, y, w, h).to_image();
    }
    if s.clean || s.mode == Mode::BlackWhite {
        let b = Background::of(&i);
        b.whiten(&mut i);
    }
    if s.brightness != 0 || s.contrast != 0 {
        let c = 1.0 + s.contrast.clamp(-100, 100) as f32 / 100.0;
        let b = s.brightness.clamp(-100, 100) as f32 * 1.27;
        let table: [u8; 256] = std::array::from_fn(|v| ((v as f32 - 128.0) * c + 128.0 + b).clamp(0.0, 255.0) as u8);
        for v in i.iter_mut() {
            *v = table.get(usize::from(*v)).copied().unwrap_or(*v);
        }
    }
    match s.mode {
        Mode::Colour => {}
        Mode::Grey => i.pixels_mut().for_each(|p| p.0 = [luma(p.0); 3]),
        Mode::BlackWhite => {
            i.pixels_mut()
                .for_each(|p| p.0 = if luma(p.0) < 170 { [0; 3] } else { [255; 3] });
            remove_specks(&mut i);
        }
    }
    i
}

fn luma([r, g, b]: [u8; 3]) -> u8 {
    ((u32::from(r) * 299 + u32::from(g) * 587 + u32::from(b) * 114) / 1000) as u8
}

/// Position and size in pixels, always at least one pixel and inside the image
pub(crate) fn pixels(f: Frame, (w, h): (u32, u32)) -> (u32, u32, u32, u32) {
    let [l, t, r, b] = f.map(|v| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 });
    let edge = |v: f32, n: u32| (v * n as f32).round() as u32;
    let x = edge(l.min(r), w).min(w.saturating_sub(1));
    let y = edge(t.min(b), h).min(h.saturating_sub(1));
    (
        x,
        y,
        edge(l.max(r), w).clamp(x + 1, w.max(1)) - x,
        edge(t.max(b), h).clamp(y + 1, h.max(1)) - y,
    )
}

/// Whether this angle is worth turning the page
pub(crate) fn turns(degrees: f32) -> bool {
    degrees.is_finite() && degrees.abs() > 0.01
}

/// Pixels to add on every side
pub(crate) fn room((w, h): (u32, u32), margin: f32) -> u32 {
    if margin.is_finite() {
        (margin.clamp(0.0, 0.4) * w.max(h) as f32).round() as u32
    } else {
        0
    }
}

/// Turns around the centre and returns `area` (left, top, width, height) of the page with `margin` pixels around it.
/// New corners become white or continue the edge. The latter is needed for whitening, because white corners would hide
/// the real colour of the paper.
///
/// Bicubic interpolation (Catmull-Rom) keeps small print sharp. The rows are shared between the processor cores.
fn turn(i: &RgbImage, degrees: f32, margin: u32, area: (u32, u32, u32, u32), continue_edge: bool) -> RgbImage {
    let (w, h) = (i.width() as usize, i.height() as usize);
    let (left, top, width, height) = area;
    let mut out = RgbImage::new(width, height);
    if w == 0 || h == 0 || width == 0 || height == 0 {
        return out;
    }
    let (sin, cos) = degrees.to_radians().sin_cos();
    let (cx, cy) = ((w as f32 - 1.0) / 2.0, (h as f32 - 1.0) / 2.0);
    let (left, top) = (left as f32 - margin as f32 - cx, top as f32 - margin as f32 - cy);
    let raw = i.as_raw().as_slice();
    let stride = w * 3;
    let weights: Vec<[f32; 4]> = (0..=256)
        .map(|k| {
            let f = k as f32 / 256.0;
            let (f2, f3) = (f * f, f * f * f);
            [
                (2.0 * f2 - f - f3) / 2.0,
                (2.0 - 5.0 * f2 + 3.0 * f3) / 2.0,
                (f + 4.0 * f2 - 3.0 * f3) / 2.0,
                (f3 - f2) / 2.0,
            ]
        })
        .collect();
    let weight = |f: f32| {
        weights
            .get((f * 256.0 + 0.5) as usize)
            .copied()
            .unwrap_or([0.0, 1.0, 0.0, 0.0])
    };
    // Slow path at the border of the page
    let outside = |x: isize, y: isize| -> [f32; 3] {
        let (nx, ny) = (x.clamp(0, w as isize - 1), y.clamp(0, h as isize - 1));
        if !continue_edge && (nx, ny) != (x, y) {
            return [255.0; 3];
        }
        let at = ny as usize * stride + nx as usize * 3;
        std::array::from_fn(|c| raw.get(at + c).map_or(255.0, |v| f32::from(*v)))
    };
    let row = |y: usize, line: &mut [u8]| {
        let dy = y as f32 + top;
        for (x, pixel) in line.as_chunks_mut::<3>().0.iter_mut().enumerate() {
            let dx = x as f32 + left;
            let (sx, sy) = (cx + dx * cos + dy * sin, cy - dx * sin + dy * cos);
            let (bx, by) = (sx.floor(), sy.floor());
            let (wx, wy) = (weight(sx - bx), weight(sy - by));
            let (ix, iy) = (bx as isize, by as isize);
            let mut sum = [0f32; 3];
            if ix >= 1 && iy >= 1 && ix + 2 < w as isize && iy + 2 < h as isize {
                let start = (iy as usize - 1) * stride + (ix as usize - 1) * 3;
                for (k, v) in wy.iter().enumerate() {
                    let from = start + k * stride;
                    if let Some([r0, g0, b0, r1, g1, b1, r2, g2, b2, r3, g3, b3]) = raw.get(from..from + 12) {
                        let mix = |a: &u8, b: &u8, c: &u8, d: &u8| {
                            f32::from(*a) * wx[0]
                                + f32::from(*b) * wx[1]
                                + f32::from(*c) * wx[2]
                                + f32::from(*d) * wx[3]
                        };
                        sum[0] += mix(r0, r1, r2, r3) * v;
                        sum[1] += mix(g0, g1, g2, g3) * v;
                        sum[2] += mix(b0, b1, b2, b3) * v;
                    }
                }
            } else if !continue_edge && (ix < -2 || iy < -2 || ix > w as isize || iy > h as isize) {
                sum = [255.0; 3];
            } else {
                for (k, v) in wy.iter().enumerate() {
                    for (n, u) in wx.iter().enumerate() {
                        let p = outside(ix + n as isize - 1, iy + k as isize - 1);
                        for (s, c) in sum.iter_mut().zip(p) {
                            *s += c * u * v;
                        }
                    }
                }
            }
            for (p, s) in pixel.iter_mut().zip(sum) {
                *p = (s + 0.5).clamp(0.0, 255.0) as u8;
            }
        }
    };
    in_rows(&mut out, width as usize * 3, width as usize * height as usize, row);
    out
}

/// Paper colour in coarse tiles
struct Background {
    tiles: RgbImage,
    edge: u32,
}

impl Background {
    fn of(i: &RgbImage) -> Self {
        let (w, h) = i.dimensions();
        let edge = (w.max(h) / 64).max(8);
        let (tw, th) = (w.div_ceil(edge), h.div_ceil(edge));
        let mut tiles = RgbImage::from_fn(tw, th, |tx, ty| {
            let mut count = [[0u32; 256]; 3];
            let mut n = 0;
            let step = (edge / 16).max(1) as usize;
            for y in (ty * edge..((ty + 1) * edge).min(h)).step_by(step) {
                for x in (tx * edge..((tx + 1) * edge).min(w)).step_by(step) {
                    let p = i.get_pixel(x, y).0;
                    for (c, v) in count.iter_mut().zip(p) {
                        if let Some(e) = c.get_mut(usize::from(v)) {
                            *e += 1;
                        }
                    }
                    n += 1;
                }
            }
            // The bright 85 percent mark is paper, not ink
            Rgb(count.map(|c| {
                let mut rest = n * 85 / 100;
                c.iter()
                    .position(|k| {
                        let hit = rest < *k;
                        rest = rest.saturating_sub(*k);
                        hit
                    })
                    .unwrap_or(255) as u8
            }))
        });
        // Dark tiles are photos or black areas, not paper: take over the neighbours, else leave them alone
        for _ in 0..3 {
            let old = tiles.clone();
            for (x, y, p) in tiles.enumerate_pixels_mut() {
                let mut best = p.0;
                for (dx, dy) in [(-1i64, 0i64), (1, 0), (0, -1), (0, 1)] {
                    if let (Ok(nx), Ok(ny)) = (u32::try_from(i64::from(x) + dx), u32::try_from(i64::from(y) + dy))
                        && let Some(q) = old.get_pixel_checked(nx, ny)
                        && luma(q.0) > luma(best)
                    {
                        best = q.0;
                    }
                }
                p.0 = best;
            }
        }
        Self {
            tiles: imageops::blur(&tiles, 1.2),
            edge,
        }
    }

    fn whiten(&self, i: &mut RgbImage) {
        let (tw, th) = self.tiles.dimensions();
        let half = self.edge as f32 / 2.0;
        let w = i.width();
        // Weights for each column are the same in every row
        let split = |v: u32, n: u32| {
            let f = ((v as f32 - half) / self.edge as f32).clamp(0.0, (n - 1) as f32);
            (f as u32, (f as u32 + 1).min(n - 1), f.fract())
        };
        let columns: Vec<_> = (0..w).map(|x| split(x, tw)).collect();
        let (line, effort) = (w as usize * 3, w as usize * i.height() as usize);
        in_rows(i, line, effort, |y, line| {
            let (y0, y1, fy) = split(y as u32, th);
            for (p, (x0, x1, fx)) in line.as_chunks_mut::<3>().0.iter_mut().zip(&columns) {
                let q = [(*x0, y0), (*x1, y0), (*x0, y1), (*x1, y1)].map(|(x, y)| self.tiles.get_pixel(x, y).0);
                let [a, b, c, d] = q;
                for (k, v) in p.iter_mut().enumerate() {
                    let g = |t: [u8; 3]| t.get(k).map_or(255.0, |v| f32::from(*v));
                    let paper = (g(a) * (1.0 - fx) + g(b) * fx) * (1.0 - fy) + (g(c) * (1.0 - fx) + g(d) * fx) * fy;
                    // Never brighten more than threefold, otherwise dark pictures turn into noise
                    let bright = f32::from(*v) * 255.0 / paper.max(85.0);
                    // The last few percent become pure white: removes paper grain and what shines through
                    *v = if bright > 228.0 {
                        255
                    } else {
                        (bright * 255.0 / 240.0).min(255.0) as u8
                    };
                }
            }
        });
    }
}

/// Removes single black pixels without neighbours.
///
/// Remembers only the rows around the current one as they were, because a page at 1200 dpi has more than 400 MB.
fn remove_specks(i: &mut RgbImage) {
    let (w, h) = i.dimensions();
    if w == 0 {
        return;
    }
    // Which pixels of a row are black, with a white one at both ends
    let black = |i: &RgbImage, y: u32, row: &mut Vec<bool>| {
        row.clear();
        row.push(false);
        match i.rows().nth(y as usize) {
            Some(pixels) => row.extend(pixels.map(|p| p.0[0] == 0)),
            None => row.resize(w as usize + 1, false),
        }
        row.push(false);
    };
    let (mut above, mut here, mut below) = (vec![false; w as usize + 2], Vec::new(), Vec::new());
    black(i, 0, &mut here);
    for y in 0..h {
        black(i, y + 1, &mut below);
        let near = above.windows(3).zip(here.windows(3)).zip(below.windows(3));
        for (x, ((a, b), c)) in (0..w).zip(near) {
            let count = || a.iter().chain(b).chain(c).filter(|v| **v).count();
            if b.get(1) == Some(&true) && count() <= 2 {
                i.put_pixel(x, y, Rgb([255; 3]));
            }
        }
        std::mem::swap(&mut above, &mut here);
        std::mem::swap(&mut here, &mut below);
    }
}

/// What a look at the finished scan reveals
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Findings {
    /// Correction in degrees, 0 if the page is straight or the angle unclear
    pub angle: f32,
    pub blank: bool,
}

pub fn examine(i: &RgbImage) -> Findings {
    look(i).0
}

/// Like [`examine`]. The second value is the angle the content suggests, even if that alone is not enough to turn a page.
pub(crate) fn look(i: &RgbImage) -> (Findings, f32) {
    let small = reduced(i, 1000);
    let mut white = small;
    Background::of(&white).whiten(&mut white);
    let g = GrayImage::from_fn(white.width(), white.height(), |x, y| {
        image::Luma([luma(white.get_pixel(x, y).0)])
    });
    let (w, h) = g.dimensions();
    let (mx, my) = (w / 25, h / 25);
    let dark: Vec<(f32, f32)> = g
        .enumerate_pixels()
        .filter(|(x, y, p)| p.0[0] < 160 && *x > mx && *y > my && *x < w - mx && *y < h - my)
        .map(|(x, y, _)| (x as f32 - w as f32 / 2.0, y as f32 - h as f32 / 2.0))
        .collect();
    let total = (w * h) as usize;
    // Faint pencil counts as well, only a truly empty page is called blank
    let faint = g
        .enumerate_pixels()
        .filter(|(x, y, p)| p.0[0] < 235 && *x > mx && *y > my && *x < w - mx && *y < h - my)
        .count();
    let (angle, hint) = if dark.len() < 300 || dark.len() > total / 3 {
        (0.0, 0.0)
    } else {
        skew(&dark, h)
    };
    let blank = faint < total / 5000;
    (Findings { angle, blank }, hint)
}

/// Lines of text give sharp peaks in the row totals if the angle is right. Returns the angle if it is certain, and the
/// best one in any case.
fn skew(dark: &[(f32, f32)], h: u32) -> (f32, f32) {
    let rows = |degrees: f32| {
        let (sin, cos) = degrees.to_radians().sin_cos();
        let mut rows = vec![0f32; h as usize * 2];
        for (x, y) in dark {
            let r = (x * sin + y * cos + h as f32) as usize;
            if let Some(v) = rows.get_mut(r) {
                *v += 1.0;
            }
        }
        rows
    };
    let score = |degrees: f32| {
        rows(degrees)
            .windows(2)
            .map(|p| match p {
                [a, b] => (a - b) * (a - b),
                _ => 0.0,
            })
            .sum::<f32>()
    };
    let best = |from: f32, step: f32, n: i32| {
        (-n..=n)
            .map(|k| from + k as f32 * step)
            .map(|d| (score(d), d))
            .max_by(|a, b| a.0.total_cmp(&b.0))
            .map_or(0.0, |b| b.1)
    };
    let coarse = best(0.0, 0.5, 30);
    let fine = best(coarse, 0.1, 6);
    // Only suggest a correction if it is visible and clearly better than leaving the page alone
    if fine.abs() < 0.25 || fine.abs() > 14.9 || score(fine) < score(0.0) * 1.15 {
        return (0.0, 0.0);
    }
    // A slanted signature or drawing looks like a crooked line as well. The further the page would be turned, the more
    // lines have to agree.
    let certain = lines(&rows(fine)) as f32 >= 2.0 + fine.abs();
    (if certain { fine } else { 0.0 }, fine)
}

/// Number of separate lines in the row totals
fn lines(rows: &[f32]) -> usize {
    let used = rows.iter().filter(|v| **v > 0.0).count().max(1);
    let mean = rows.iter().sum::<f32>() / used as f32;
    let (mut count, mut inside) = (0, false);
    for v in rows {
        if !inside && *v > mean {
            count += 1;
        }
        inside = *v > if inside { mean * 0.5 } else { mean };
    }
    count
}

/// Places images in their real size on a white sheet, one below the other. Too large ones are scaled down.
pub fn compose(sheet: (u32, u32), images: &[(RgbImage, u32)], dpi: u32) -> RgbImage {
    let mut out = RgbImage::from_pixel(sheet.0, sheet.1, Rgb([255; 3]));
    let part = sheet.1 / (images.len().max(1) as u32);
    for (n, (i, from)) in images.iter().enumerate() {
        let real = f64::from(dpi) / f64::from((*from).max(1));
        let fit = (f64::from(sheet.0) / f64::from(i.width())).min(f64::from(part) / f64::from(i.height()));
        let k = if real <= fit * 1.02 { real } else { fit };
        let (w, h) = (
            (f64::from(i.width()) * k).round().max(1.0) as u32,
            (f64::from(i.height()) * k).round().max(1.0) as u32,
        );
        // Most of the way without another large image
        let small = (w.max(h) < i.width().max(i.height())).then(|| reduced(i, w.max(h)));
        let near = small.as_ref().unwrap_or(i);
        let exact = ((w, h) != near.dimensions()).then(|| imageops::resize(near, w, h, imageops::FilterType::Triangle));
        imageops::replace(
            &mut out,
            exact.as_ref().unwrap_or(near),
            (i64::from(sheet.0) - i64::from(w)) / 2,
            i64::from(part) * n as i64 + (i64::from(part) - i64::from(h)) / 2,
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_turn_reuses_the_buffer_and_preserves_every_channel() {
        for (w, h) in [(1, 1), (6, 9), (7, 5)] {
            let i = RgbImage::from_fn(w, h, |x, y| Rgb([x as u8, y as u8, 240]));
            let address = i.as_ptr();
            let expected = imageops::rotate180(&i);
            let turned = render(
                i,
                &Steps {
                    turns: 2,
                    ..Steps::default()
                },
                true,
            );
            assert_eq!(turned.as_ptr(), address);
            assert_eq!(turned, expected);
        }
    }

    /// Yellowish paper with a shadow and rows of "text"
    fn page(angle: f32) -> RgbImage {
        let i = RgbImage::from_fn(1240, 1754, |x, y| {
            let shade = 235 - (x / 40) as u8;
            let text = y % 50 < 12 && x % 17 < 11 && (150..1090).contains(&x) && (200..1500).contains(&y);
            if text {
                Rgb([40, 40, 45])
            } else {
                Rgb([shade, shade - 4, shade - 20])
            }
        });
        turned(i, angle)
    }

    fn turned(i: RgbImage, angle: f32) -> RgbImage {
        if angle == 0.0 {
            return i;
        }
        let all = (0, 0, i.width(), i.height());
        turn(&i, angle, 0, all, false)
    }

    #[test]
    fn margin_keeps_corners_and_frames_are_exact() {
        let i = RgbImage::from_fn(600, 900, |x, y| {
            Rgb([
                (x / 3) as u8,
                (y / 4) as u8,
                if (x / 40 + y / 40) % 2 == 0 { 40 } else { 220 },
            ])
        });
        // Room alone moves nothing
        let s = Steps {
            margin: 0.1,
            ..Steps::default()
        };
        let wide = render(i.clone(), &s, true);
        assert_eq!(wide.dimensions(), (780, 1080));
        assert_eq!(imageops::crop_imm(&wide, 90, 90, 600, 900).to_image(), i);
        // Calculating only the frame gives the same pixels as cutting the whole page
        let s = Steps {
            angle: 17.0,
            margin: 0.2,
            crop: Some([0.1, 0.3, 0.75, 0.9]),
            ..Steps::default()
        };
        let whole = render(i.clone(), &s, false);
        let (x, y, w, h) = pixels([0.1, 0.3, 0.75, 0.9], whole.dimensions());
        assert_eq!(
            render(i.clone(), &s, true),
            imageops::crop_imm(&whole, x, y, w, h).to_image()
        );
        // There and back again
        let back = turn(&whole, -17.0, 0, (0, 0, whole.width(), whole.height()), false);
        let same = imageops::crop_imm(&back, 180, 180, 600, 900).to_image();
        let error: u64 = same.iter().zip(i.iter()).map(|(a, b)| u64::from(a.abs_diff(*b))).sum();
        assert!(error / (i.len() as u64) < 4, "{error}");
    }

    #[test]
    fn skew_is_found_and_corrected() {
        assert_eq!(examine(&page(0.0)).angle, 0.0);
        for a in [-4.0, -1.5, 0.8, 3.0] {
            let found = examine(&page(a)).angle;
            assert!((found + a).abs() < 0.25, "{a}: {found}");
        }
    }

    #[test]
    fn cleaning_gives_white_paper_and_keeps_text() {
        let s = Steps {
            clean: true,
            ..Steps::default()
        };
        let i = render(page(0.0), &s, true);
        let white = i.pixels().filter(|p| p.0 == [255; 3]).count();
        assert!(white > i.pixels().len() * 7 / 10, "{white}");
        assert!(luma(i.get_pixel(172, 205).0) < 80);
        // A clean page must not get worse
        let clean = RgbImage::from_fn(600, 800, |x, y| {
            Rgb([if x % 30 < 3 && y % 20 < 10 { 0 } else { 255 }; 3])
        });
        assert_eq!(render(clean.clone(), &s, true), clean);
    }

    #[test]
    fn blank_pages() {
        assert!(!examine(&page(0.0)).blank);
        let paper = RgbImage::from_fn(1240, 1754, |x, y| {
            Rgb([240 - (x / 80) as u8 - ((x * 7 + y * 13) % 5) as u8; 3])
        });
        assert!(examine(&paper).blank);
        let mut note = paper.clone();
        for x in 400..700 {
            for y in 600..606 {
                note.put_pixel(x, y, Rgb([150; 3]));
            }
        }
        assert!(!examine(&note).blank, "a faint line is not a blank page");
    }

    #[test]
    fn redaction_removes_every_trace() {
        let mut i = RgbImage::from_pixel(400, 400, Rgb([250; 3]));
        for x in 100..200 {
            i.put_pixel(x, 150, Rgb([200, 0, 0]));
        }
        let s = Steps {
            redact: vec![[0.2, 0.3, 0.6, 0.5]],
            clean: true,
            ..Steps::default()
        };
        let out = render(i, &s, true);
        assert!(out.pixels().all(|p| p.0 == [0; 3] || p.0[0] > 240));
        assert_eq!(out.get_pixel(150, 150).0, [0; 3]);
    }

    #[test]
    fn only_lonely_pixels_are_removed() {
        // Every pixel sees the unchanged neighbours, also at the border
        let slow = |i: &RgbImage| {
            RgbImage::from_fn(i.width(), i.height(), |x, y| {
                let near = (y.saturating_sub(1)..=y + 1)
                    .flat_map(|b| (x.saturating_sub(1)..=x + 1).map(move |a| (a, b)))
                    .filter(|(a, b)| i.get_pixel_checked(*a, *b).is_some_and(|p| p.0[0] == 0))
                    .count();
                let p = *i.get_pixel(x, y);
                if p.0[0] == 0 && near <= 2 { Rgb([255; 3]) } else { p }
            })
        };
        let mut seed = 1u32;
        for (w, h) in [(1, 1), (1, 40), (40, 1), (2, 2), (61, 47)] {
            for share in [3, 6, 12] {
                let mut i = RgbImage::from_fn(w, h, |_, _| {
                    seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                    Rgb([if (seed >> 16).is_multiple_of(share) { 0 } else { 255 }; 3])
                });
                let expected = slow(&i);
                remove_specks(&mut i);
                assert!(i == expected, "{w} x {h}, {share}");
            }
        }
        remove_specks(&mut RgbImage::new(0, 0));
    }

    #[test]
    fn odd_steps_never_panic() {
        for f in [
            [0.0, 0.0, 0.0, 0.0],
            [1.0, 1.0, 1.0, 1.0],
            [f32::NAN, 2.0, -1.0, 0.5],
            [0.9, 0.9, 0.1, 0.1],
        ] {
            for (w, h) in [(1, 1), (3, 900), (70, 20)] {
                let s = Steps {
                    turns: 7,
                    angle: 12.0,
                    margin: f[0],
                    crop: Some(f),
                    redact: vec![f],
                    mask_angle: 12.0,
                    clean: true,
                    brightness: 500,
                    contrast: -500,
                    mode: Mode::BlackWhite,
                };
                let i = render(RgbImage::new(w, h), &s, true);
                examine(&i);
                crate::detect::examine(&i, true);
            }
        }
    }
}
