//! Removes what lies under the black areas from the scan itself, before anything else is calculated from it.
//!
//! Blackening the finished page is not enough. A JPEG spreads every detail over a block of 8 x 8 pixels, and its colours
//! often over twice as much, so faint traces of hidden text surround it. Turning a page mixes neighbouring pixels.
//! Blocks that touch a black area therefore get the colour of the paper. Where only the colours can contain traces,
//! the brightness stays, so that neighbouring lines remain readable.
use crate::{
    imaging::{Frame, Steps, pixels, room, turns},
    jpeg,
};
use image::{Rgb, RgbImage};

/// Colours are stored with a lower resolution and drawn softly beyond the edge of their block
const SOFT: u32 = 4;

/// Arrangement of the blocks in the unturned scan
struct Grid {
    size: (u32, u32),
    /// Blocks without any usable content once they touch a black area
    block: (u32, u32),
    /// How far such blocks reach beyond their edge
    reach: u32,
    /// Blocks of colour and the brightness of every pixel, if both are stored separately
    colour: Option<((u32, u32), Vec<u8>)>,
}

impl Grid {
    fn of(data: &[u8], size: (u32, u32)) -> Self {
        let plain = |block, reach| Self {
            size,
            block,
            reach,
            colour: None,
        };
        if !data.starts_with(&[0xff, 0xd8]) {
            return plain((1, 1), 0);
        }
        // Nobody knows what a damaged or unusual file does
        let Some(channels) = jpeg::sampling(data) else {
            return plain((32, 32), 32);
        };
        let most = channels.iter().fold((1, 1), |m, c| (m.0.max(c.0), m.1.max(c.1)));
        let whole = (8 * most.0, 8 * most.1);
        if channels.len() == 1 || channels.iter().all(|c| *c == most) {
            return plain((8, 8), 0);
        }
        match brightness(data, size).filter(|_| channels.first() == Some(&most)) {
            Some(plane) => Self {
                colour: Some((whole, plane)),
                ..plain((8, 8), 0)
            },
            None => plain(whole, SOFT),
        }
    }
}

/// Brightness as it is stored, without the detour over red, green and blue
fn brightness(data: &[u8], size: (u32, u32)) -> Option<Vec<u8>> {
    use zune_jpeg::{
        JpegDecoder,
        zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions},
    };
    let options = DecoderOptions::default()
        .set_strict_mode(false)
        .set_max_width(size.0 as usize)
        .set_max_height(size.1 as usize)
        .jpeg_set_out_colorspace(ColorSpace::Luma);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(data), options);
    decoder.decode_headers().ok()?;
    if decoder.input_colorspace()? != ColorSpace::YCbCr {
        return None;
    }
    let plane = decoder.decode().ok()?;
    (plane.len() == size.0 as usize * size.1 as usize).then_some(plane)
}

/// Rectangle in the unturned scan: left, top, right, bottom
type Block = [u32; 4];

/// All blocks of this size that touch the black area, wherever the page was turned to
fn touched(s: &Steps, f: Frame, (w, h): (u32, u32), block: (u32, u32), reach: u32) -> Vec<Block> {
    let sideways = s.turns % 2 == 1;
    let (tw, th) = if sideways { (h, w) } else { (w, h) };
    let margin = room((tw, th), s.margin);
    let angle = if turns(s.mask_angle) { s.mask_angle } else { 0.0 };
    let (sin, cos) = angle.to_radians().sin_cos();
    let (x, y, mw, mh) = pixels(f, (tw + 2 * margin, th + 2 * margin));
    // Everything is measured from the centre of the page
    let centre = |at: u32, length: u32, all: u32| at as f32 + length as f32 / 2.0 - margin as f32 - all as f32 / 2.0;
    let mask = (centre(x, mw, tw), centre(y, mh, th));
    let more = reach as f32 + if angle == 0.0 { 0.0 } else { 1.0 };
    let half = (mw as f32 / 2.0 + more, mh as f32 / 2.0 + more);
    let mut all = Vec::new();
    for top in (0..h).step_by(block.1 as usize) {
        for left in (0..w).step_by(block.0 as usize) {
            let (right, bottom) = ((left + block.0).min(w), (top + block.1).min(h));
            let (cx, cy) = (
                (left + right) as f32 / 2.0 - w as f32 / 2.0,
                (top + bottom) as f32 / 2.0 - h as f32 / 2.0,
            );
            let (mut bw, mut bh) = ((right - left) as f32 / 2.0, (bottom - top) as f32 / 2.0);
            if sideways {
                (bw, bh) = (bh, bw);
            }
            let (cx, cy) = match s.turns % 4 {
                1 => (-cy, cx),
                2 => (-cx, -cy),
                3 => (cy, -cx),
                _ => (cx, cy),
            };
            let (cx, cy) = (cx * cos - cy * sin, cx * sin + cy * cos);
            let (bw, bh) = (bw * cos.abs() + bh * sin.abs(), bw * sin.abs() + bh * cos.abs());
            if (cx - mask.0).abs() < half.0 + bw && (cy - mask.1).abs() < half.1 + bh {
                all.push([left, top, right, bottom]);
            }
        }
    }
    all
}

/// The same rectangle in an image that may be smaller than the scan
fn scaled([l, t, r, b]: Block, i: &RgbImage, size: (u32, u32)) -> Block {
    let down = |v: u32, n: u32, all: u32| (u64::from(v) * u64::from(n) / u64::from(all.max(1))) as u32;
    let up = |v: u32, n: u32, all: u32| (u64::from(v) * u64::from(n)).div_ceil(u64::from(all.max(1))) as u32;
    let (w, h) = i.dimensions();
    [
        down(l, w, size.0),
        down(t, h, size.1),
        up(r, w, size.0).min(w),
        up(b, h, size.1).min(h),
    ]
}

/// Which parts of the scan contain no trace of anything hidden, in squares of 8 pixels
struct Clean {
    columns: u32,
    rows: u32,
    squares: Vec<bool>,
}

impl Clean {
    fn new((w, h): (u32, u32)) -> Self {
        let (columns, rows) = (w.div_ceil(8), h.div_ceil(8));
        Self {
            columns,
            rows,
            squares: vec![true; columns as usize * rows as usize],
        }
    }

    fn spoil(&mut self, [l, t, r, b]: Block, reach: u32) {
        let last = |v: u32, n: u32| (v + reach).div_ceil(8).min(n);
        for y in t.saturating_sub(reach) / 8..last(b, self.rows) {
            for x in l.saturating_sub(reach) / 8..last(r, self.columns) {
                if let Some(s) = self.squares.get_mut((y * self.columns + x) as usize) {
                    *s = false;
                }
            }
        }
    }

    /// Colour of the paper around these blocks, white if nothing around them may be looked at
    fn paper(&self, i: &RgbImage, size: (u32, u32), blocks: &[Block]) -> Rgb<u8> {
        const AROUND: u32 = 4;
        let edge = |n: usize, start: u32, pick: fn(u32, u32) -> u32| {
            blocks.iter().filter_map(|b| b.get(n)).copied().fold(start, pick)
        };
        let (l, t) = (edge(0, u32::MAX, u32::min) / 8, edge(1, u32::MAX, u32::min) / 8);
        let (r, b) = (edge(2, 0, u32::max).div_ceil(8), edge(3, 0, u32::max).div_ceil(8));
        let mut count = [[0u32; 256]; 3];
        let mut n = 0;
        for y in t.saturating_sub(AROUND)..(b + AROUND).min(self.rows) {
            for x in l.saturating_sub(AROUND)..(r + AROUND).min(self.columns) {
                if self.squares.get((y * self.columns + x) as usize) != Some(&true) {
                    continue;
                }
                let square = [x * 8, y * 8, (x * 8 + 8).min(size.0), (y * 8 + 8).min(size.1)];
                let [l, t, r, b] = scaled(square, i, size);
                for (px, py) in (t..b).step_by(2).flat_map(|y| (l..r).step_by(2).map(move |x| (x, y))) {
                    for (c, v) in count.iter_mut().zip(i.get_pixel(px, py).0) {
                        if let Some(c) = c.get_mut(usize::from(v)) {
                            *c += 1;
                        }
                    }
                    n += 1;
                }
            }
        }
        if n == 0 {
            return Rgb([255; 3]);
        }
        // Most of a page is paper, and paper is brighter than ink
        Rgb(count.map(|c| {
            let mut seen = 0;
            c.iter()
                .position(|k| {
                    seen += k;
                    seen * 4 > n * 3
                })
                .unwrap_or(255) as u8
        }))
    }
}

/// Removes everything under the black areas from a scan in full resolution. `data` is the file it was read from.
pub(crate) fn hide(i: &mut RgbImage, s: &Steps, data: &[u8]) {
    if !s.redact.is_empty() {
        let grid = Grid::of(data, i.dimensions());
        clear(i, s, &grid);
    }
}

/// The same for a reduced picture that is only shown on the screen. `size` is that of the whole scan.
pub fn hide_reduced(i: &mut RgbImage, s: &Steps, size: (u32, u32)) {
    if s.redact.is_empty() {
        return;
    }
    if crate::imaging::check_size(size.0, size.1).is_err() {
        i.fill(0);
        return;
    }
    let grid = Grid {
        size,
        block: (8, 8),
        reach: 0,
        colour: None,
    };
    clear(i, s, &grid);
}

fn clear(i: &mut RgbImage, s: &Steps, grid: &Grid) {
    let mut clean = Clean::new(grid.size);
    let find = |block, reach| -> Vec<Vec<Block>> {
        let one = |f: &Frame| touched(s, *f, grid.size, block, reach);
        s.redact.iter().map(one).collect()
    };
    let blocks = find(grid.block, grid.reach);
    let colours = grid.colour.as_ref().map(|c| find(c.0, 0)).unwrap_or_default();
    blocks.iter().flatten().for_each(|b| clean.spoil(*b, grid.reach));
    colours.iter().flatten().for_each(|b| clean.spoil(*b, SOFT));
    let papers: Vec<Rgb<u8>> = blocks.iter().map(|b| clean.paper(i, grid.size, b)).collect();
    if let Some((_, plane)) = &grid.colour {
        let (w, h) = grid.size;
        for (blocks, paper) in colours.iter().zip(&papers) {
            let bright =
                (299 * i32::from(paper.0[0]) + 587 * i32::from(paper.0[1]) + 114 * i32::from(paper.0[2])) / 1000;
            for [l, t, r, b] in blocks {
                for y in t.saturating_sub(SOFT)..(b + SOFT).min(h) {
                    for x in l.saturating_sub(SOFT)..(r + SOFT).min(w) {
                        let v = plane.get(y as usize * w as usize + x as usize).copied().unwrap_or(255);
                        let darker = i32::from(v) - bright;
                        i.put_pixel(x, y, Rgb(paper.0.map(|c| (i32::from(c) + darker).clamp(0, 255) as u8)));
                    }
                }
            }
        }
    }
    for (blocks, paper) in blocks.iter().zip(&papers) {
        for block in blocks {
            let [l, t, r, b] = scaled(*block, i, grid.size);
            for y in t..b {
                for x in l..r {
                    i.put_pixel(x, y, *paper);
                }
            }
        }
    }
}
