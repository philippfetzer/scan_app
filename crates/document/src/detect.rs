//! Finds the object on the glass: a sheet, card, receipt or photo that is smaller than the scan or lies crooked.
//!
//! 1. Steep brightness or colour changes in a reduced image mark edges and content. A soft shadow is not steep.
//! 2. The convex hull of these marks gives candidate rectangles.
//! 3. Every side of a rectangle has to show a real edge: samples across it are fitted with a straight line.
//! 4. Printed lines, blocks of text and anything else that is not clearly the rim of an object is turned down.
//!
//! When in doubt the page stays as it is: a frame that cuts content is worse than none.
use crate::imaging::{self, Findings, Frame, Steps};
use image::RgbImage;

/// Longer edge of the image used to measure the edges, about 137 dpi for A4
const FINE: u32 = 1600;
/// Longer edge of the image used to find marks
const COARSE: u32 = 800;
/// Sheets that fill the glass, in millimetres
const SHEETS: [(f32, f32); 2] = [(210.0, 297.0), (215.9, 279.4)];

/// Suggested straightening and frame. The default changes nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Correction {
    /// The rim of an object was recognised
    pub found: bool,
    /// Degrees clockwise, see [`Steps::angle`]
    pub angle: f32,
    /// Frame of the turned page, `None` keeps everything
    pub crop: Option<Frame>,
    /// Additional room around the page, see [`Steps::margin`]
    pub margin: f32,
    /// 0 to 1, share of the rim that was seen
    pub confidence: f32,
    /// The object is dark or coloured, so a white background would spoil it
    pub coloured: bool,
}

impl Correction {
    pub fn apply(&self, s: &mut Steps) {
        s.angle = self.angle;
        s.crop = self.crop;
        s.margin = self.margin;
    }
}

/// Looks at a scan of the whole glass whose resolution is not known. The proportions tell A4 from Letter.
pub fn examine(i: &RgbImage, to_content: bool) -> (Findings, Correction) {
    examine_scan(i, to_content, 0.0)
}

/// Looks at a new scan whose longer edge has this length in millimetres. A length no glass has is ignored. With `to_content` the user has said that there
/// is an object, as "photo" or "receipt": then an unclear one is still cut to everything visible. Without, it may as well
/// be a page with a picture on it.
pub fn examine_scan(i: &RgbImage, to_content: bool, long: f32) -> (Findings, Correction) {
    let (w, h) = (i.width() as f32, i.height() as f32);
    let long = match long {
        250.0..=320.0 => long,
        _ if w.max(h) < w.min(h) * 1.35 => 279.4,
        _ => 297.0,
    };
    let fine = imaging::reduced(i, FINE);
    let (mut findings, hint) = imaging::look(&fine);
    let correction = Search::new(&fine, long, to_content).run(findings, hint);
    findings.angle = correction.angle;
    (findings, correction)
}

type Point = (f32, f32);

fn dot(a: Point, b: Point) -> f32 {
    a.0 * b.0 + a.1 * b.1
}

/// Axes of the page after turning it by `degrees`: a point `p` ends up at `(dot(p, u), dot(p, v))`.
fn axes(degrees: f32) -> (Point, Point) {
    let (s, c) = degrees.to_radians().sin_cos();
    ((c, -s), (s, c))
}

/// Left, top, right, bottom of all points on the turned page
fn extent(points: &[Point], degrees: f32) -> [f32; 4] {
    let (u, v) = axes(degrees);
    points.iter().fold(
        [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY],
        |[l, t, r, b], p| {
            let (x, y) = (dot(*p, u), dot(*p, v));
            [l.min(x), t.min(y), r.max(x), b.max(y)]
        },
    )
}

fn union(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

fn median(v: &mut [f32]) -> f32 {
    v.sort_by(f32::total_cmp);
    v.get(v.len() / 2).copied().unwrap_or(0.0)
}

/// Marks that touch each other
#[derive(Clone, Default)]
struct Mark {
    /// First and last pixel of each row, enough for hull and extent
    points: Vec<Point>,
    /// Left, top, right, bottom
    area: [f32; 4],
}

impl Mark {
    fn size(&self) -> f32 {
        let [l, t, r, b] = self.area;
        (r - l).hypot(b - t)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    /// Different brightness or colour on both sides
    Step,
    /// Same on both sides, darker in between and softer towards the outside
    Shadow,
    /// A line on the paper
    Printed,
    /// Nothing continuous here
    Unclear,
    /// The object ends at the edge of the glass or continues behind it
    Glass,
}

#[derive(Clone, Copy, Debug)]
struct Side {
    kind: Kind,
    /// Distance of the edge from the middle of the page, outwards
    at: f32,
    /// Rotation in radians still missing according to this side
    turn: f32,
    coverage: f32,
    step: f32,
    /// Middle of the edge on the page before turning
    middle: Point,
    /// Visible length in pixels
    seen: f32,
    /// Edge as `at + slope * position` along the side
    line: (f32, f32),
    /// The edge is visible up to its beginning and end
    ends: [bool; 2],
}

/// Visible part of the end of a large sheet
#[derive(Clone, Copy)]
struct Rim {
    /// Where the sheet begins, also if this is its other end
    at: f32,
    coverage: f32,
    visible: f32,
    /// The other end was seen as well, so the length is certain
    both: bool,
}

struct Object {
    angle: f32,
    /// Left, top, right, bottom on the turned page, from its middle
    area: [f32; 4],
    /// The same, but only where an edge was seen
    rim: [Option<f32>; 4],
    confidence: f32,
    /// A shadow on every side: certainly a sheet and nothing printed on one
    sheet: bool,
    /// A shadow on at least one side, which nothing printed has
    raised: bool,
}

struct Search<'a> {
    i: &'a RgbImage,
    /// See [`examine_scan`]
    to_content: bool,
    centre: Point,
    /// Pixels per millimetre
    mm: f32,
    /// Smallest change that counts as an edge
    limit: f32,
    marks: Vec<Mark>,
    /// Dark strips at the border of the glass: left, top, right, bottom
    strip: [f32; 4],
}

impl<'a> Search<'a> {
    fn new(i: &'a RgbImage, long: f32, to_content: bool) -> Self {
        let (w, h) = i.dimensions();
        let mut s = Self {
            i,
            to_content,
            centre: ((w as f32 - 1.0) / 2.0, (h as f32 - 1.0) / 2.0),
            mm: w.max(h) as f32 / long,
            limit: 5.0,
            marks: Vec::new(),
            strip: [0.0; 4],
        };
        if w.min(h) >= 64 {
            s.mark();
        }
        s
    }

    /// Collects everything with a steep change in a further reduced image.
    fn mark(&mut self) {
        let small = imaging::reduced(self.i, COARSE);
        let (w, h) = (small.width() as usize, small.height() as usize);
        let raw = small.as_raw();
        let stride = w * 3;
        // Five times the change, summed over five neighbours along the edge against noise
        let mut change = vec![0u16; w * h];
        let mut histogram = [0usize; 1276];
        for y in 3..h.saturating_sub(3) {
            for x in 3..w.saturating_sub(3) {
                let at = y * stride + x * 3;
                let g = |n: usize| raw.get(n).map_or(0, |v| i32::from(*v));
                let sum = |from: usize, by: usize, over: usize| {
                    let row = |n: usize| g(n - 2 * by) + g(n - by) + g(n) + g(n + by) + g(n + 2 * by);
                    row(from + over) - row(from - over)
                };
                // Across, along, and both diagonals
                let d = (at..at + 3)
                    .flat_map(|n| {
                        [
                            sum(n, stride, 3),
                            sum(n, 3, stride),
                            sum(n, stride - 3, stride + 3),
                            sum(n, stride + 3, stride - 3),
                        ]
                    })
                    .map(i32::abs)
                    .max()
                    .unwrap_or(0) as u16;
                if let Some(c) = change.get_mut(y * w + x) {
                    *c = d;
                }
                if let Some(n) = histogram.get_mut(usize::from(d)) {
                    *n += 1;
                }
            }
        }
        // Most of a scan is plain, so the median is grain and noise
        let total: usize = histogram.iter().sum();
        let mut rest = total / 2;
        let noise = histogram
            .iter()
            .position(|n| {
                let hit = rest < *n;
                rest = rest.saturating_sub(*n);
                hit
            })
            .unwrap_or(0) as f32
            / 5.0;
        self.limit = (noise * 3.0).clamp(3.5, 14.0);
        let limit = (self.limit * 5.0) as u16;
        let long = w.max(h);

        // Straight lines along the border come from the frame of the glass, not from the object
        let zone = long / 40;
        let base = (long / 200).max(2);
        let inset: [usize; 4] = std::array::from_fn(|side| {
            let (length, depth) = if side % 2 == 0 { (h, w) } else { (w, h) };
            (base..zone)
                .filter(|k| {
                    let hits = (0..length)
                        .filter(|n| {
                            let (x, y) = match side {
                                0 => (*k, *n),
                                1 => (*n, *k),
                                2 => (depth - 1 - k, *n),
                                _ => (*n, depth - 1 - k),
                            };
                            change.get(y * w + x).is_some_and(|c| *c >= limit)
                        })
                        .count();
                    hits * 10 > length * 7
                })
                .max()
                .map_or(base, |k| k + 3)
        });
        let k = self.i.width() as f32 / w as f32;
        self.strip = inset.map(|n| if n > base { n as f32 * k } else { 0.0 });

        // Thickened by two pixels, letters grow together to lines and gaps in edges close
        let mut thick = vec![false; w * h];
        let inside = |x: usize, y: usize| x >= inset[0] && y >= inset[1] && x + inset[2] < w && y + inset[3] < h;
        let strong = |x: usize, y: usize| change.get(y * w + x).is_some_and(|c| *c >= limit);
        // A lonely pixel is noise, edges and letters are wider
        let hit = |x: usize, y: usize| {
            inside(x, y)
                && strong(x, y)
                && (y - 1..=y + 1)
                    .flat_map(|b| (x - 1..=x + 1).map(move |a| (a, b)))
                    .filter(|(a, b)| strong(*a, *b))
                    .count()
                    >= 5
        };
        for y in 2..h.saturating_sub(2) {
            for x in 2..w.saturating_sub(2) {
                if hit(x, y) {
                    for row in y - 2..=y + 2 {
                        if let Some(r) = thick.get_mut(row * w + x - 2..=row * w + x + 2) {
                            r.fill(true);
                        }
                    }
                }
            }
        }
        let mut stack = Vec::new();
        for start in 0..w * h {
            if thick.get(start) != Some(&true) {
                continue;
            }
            let mut rows: std::collections::BTreeMap<usize, (usize, usize)> = std::collections::BTreeMap::new();
            let mut pixels = Vec::new();
            // Real edges are clearly above the limit somewhere, noise is not
            let mut sure = 0;
            stack.push(start);
            while let Some(n) = stack.pop() {
                match thick.get_mut(n) {
                    Some(t) if *t => *t = false,
                    _ => continue,
                }
                let (x, y) = (n % w, n / w);
                if hit(x, y) {
                    sure += usize::from(change.get(n).is_some_and(|c| *c >= limit + limit * 2 / 5));
                    pixels.push((x, y));
                    let r = rows.entry(y).or_insert((x, x));
                    *r = (r.0.min(x), r.1.max(x));
                }
                if x > 0 {
                    stack.push(n - 1);
                }
                if x + 1 < w {
                    stack.push(n + 1);
                }
                if y > 0 {
                    stack.push(n - w);
                }
                stack.push(n + w);
            }
            let place = |x: usize, y: usize| {
                (
                    (x as f32 + 0.5) * k - 0.5 - self.centre.0,
                    (y as f32 + 0.5) * k - 0.5 - self.centre.1,
                )
            };
            let points: Vec<Point> = rows
                .iter()
                .flat_map(|(y, (a, b))| [place(*a, *y), place(*b, *y)])
                .collect();
            let m = Mark {
                area: extent(&points, 0.0),
                points,
            };
            // Dust. Letters next to each other have already grown together. Marks are 1.5 mm larger than what they show.
            // Two specks next to each other can look like more.
            let speck = || m.size() < 9.0 * self.mm && largest(pixels) * k < 2.6 * self.mm;
            if sure >= 3 && m.size() >= 5.0 * self.mm && !speck() {
                self.marks.push(m);
            }
        }
    }

    fn run(&self, f: Findings, hint: f32) -> Correction {
        let all: Vec<Point> = self.marks.iter().flat_map(|m| m.points.iter().copied()).collect();
        if let Some(o) = self.objects(&all) {
            return self.framed(&o);
        }
        // A page without visible rim: lines of text are the only hint
        let mut c = Correction {
            angle: f.angle,
            ..Correction::default()
        };
        if all.is_empty() {
            return c;
        }
        // Marks close to the glass border are usually the rim of the sheet itself
        let (w, h) = (self.i.width() as f32 / 2.0, self.i.height() as f32 / 2.0);
        let near = 5.0 * self.mm;
        let content: Vec<Point> = all
            .iter()
            .copied()
            .filter(|p| p.0.abs() < w - near && p.1.abs() < h - near)
            .collect();
        // The rims of a sheet confirm an angle for which the text alone says too little
        if hint.abs() > 2.0
            && let Some(o) = self.sheet(hint, &content)
        {
            return self.framed(&o);
        }
        if self.to_content {
            let [l, t, r, b] = extent(&all, c.angle);
            let gap = 2.0 * self.mm;
            let area = [l - gap, t - gap, r + gap, b + gap];
            if (r - l).min(b - t) > 5.0 * self.mm {
                (c.crop, c.margin) = self.frame(area);
            }
        } else if c.angle != 0.0 && !content.is_empty() {
            c.margin = self.room(extent(&content, c.angle));
        }
        c
    }

    /// A crooked sheet as large as the glass leaves it at the corners, and overexposed paper hardly differs from the lid.
    /// One visible rim in each direction is enough if a sheet of a usual size fits there with all content on it.
    /// The angle comes from the text: what is left of the rims is too short to know it better.
    ///
    /// If both sizes fit, only a side of which both ends are visible decides. Otherwise the page is not cut.
    fn sheet(&self, angle: f32, content: &[Point]) -> Option<Object> {
        if content.is_empty() {
            return None;
        }
        let inside = extent(content, angle);
        let fits: Vec<(Object, bool)> = SHEETS
            .iter()
            .filter_map(|(w, h)| {
                let (w, h) = (w * self.mm, h * self.mm);
                let (x, y) = (self.rim(0, angle, inside, w)?, self.rim(1, angle, inside, h)?);
                let area = [x.at, y.at, x.at + w, y.at + h];
                let object = Object {
                    angle,
                    area,
                    rim: area.map(Some),
                    confidence: x.coverage.min(y.coverage) * 0.7,
                    sheet: true,
                    raised: true,
                };
                Some((object, x.both || y.both))
            })
            .collect();
        let single = fits.len() == 1;
        let mut sure = fits.into_iter().filter(|f| f.1 || single);
        sure.next().filter(|_| sure.next().is_none()).map(|f| f.0)
    }

    /// Finds the left or upper (`n` 0 or 1) end of a sheet of this length around the content, from its visible rims.
    fn rim(&self, n: usize, angle: f32, inside: [f32; 4], length: f32) -> Option<Rim> {
        // Marks are larger than what they show, and the rim can be a mark itself
        let slack = 3.5 * self.mm;
        let (from, to) = (inside.get(n)? + slack, inside.get(n + 2)? - length - slack);
        let (w, h) = (self.i.width() as f32 / 2.0, self.i.height() as f32 / 2.0);
        let full = extent(&[(-w, -h), (w, -h), (-w, h), (w, h)], angle);
        let mut rims: Vec<(usize, Rim)> = Vec::new();
        for k in 0..=((from - to) / 6.0).ceil().max(0.0) as i32 {
            let start = from - k as f32 * 6.0;
            for side in [n, n + 2] {
                let mut area = full;
                *area.get_mut(side)? = if side == n { start } else { start + length };
                let s = self.edge(side, angle, area, (6, 6, 0.012), true);
                // `at` counts outwards
                let at = if side == n { -s.at } else { s.at - length };
                if matches!(s.kind, Kind::Step | Kind::Shadow) && s.coverage > 0.8 && (to..=from).contains(&at) {
                    let rim = Rim {
                        at,
                        coverage: s.coverage,
                        visible: s.coverage * s.seen,
                        both: false,
                    };
                    rims.push((side, rim));
                }
            }
        }
        let best = rims.iter().max_by(|a, b| a.1.visible.total_cmp(&b.1.visible))?;
        let both = rims
            .iter()
            .any(|r| r.0 != best.0 && (r.1.at - best.1.at).abs() < 1.5 * self.mm);
        Some(Rim { both, ..best.1 })
    }

    fn objects(&self, all: &[Point]) -> Option<Object> {
        if all.len() < 8 {
            return None;
        }
        // Everything on the glass is one object
        if let Some(o) = self.rectangle(all).filter(|o| self.alone(o)) {
            return Some(o);
        }
        // The same with a hair or a crumb next to it, which must not get lost but says nothing about the shape
        let long = self.i.width().max(self.i.height()) as f32;
        let (large, small): (Vec<&Mark>, Vec<&Mark>) = self.marks.iter().partition(|m| m.size() > long * 0.06);
        let points: Vec<Point> = large.iter().flat_map(|m| m.points.iter().copied()).collect();
        if !small.is_empty()
            && let Some(mut o) = self.rectangle(&points).filter(|o| self.alone(o))
        {
            let outside: Vec<_> = small
                .iter()
                .filter(|m| !self.at_end(m))
                .map(|m| extent(&m.points, o.angle))
                .filter(|a| !within(*a, o.area, 2.0 * self.mm))
                .collect();
            if outside.len() <= if o.sheet { 12 } else { 3 } {
                o.area = outside.into_iter().fold(o.area, union);
                return Some(o);
            }
        }
        // Several objects: one frame around all of them, if there is nothing else
        let mut parts: Vec<&&Mark> = large.iter().filter(|m| m.size() > long * 0.09).collect();
        parts.sort_by(|a, b| b.size().total_cmp(&a.size()));
        let mut found: Vec<Object> = Vec::new();
        for m in parts.into_iter().take(12) {
            let covered = found
                .iter()
                .any(|o| within(extent(&m.points, o.angle), o.area, 2.0 * self.mm));
            if !covered && let Some(o) = self.rectangle(&m.points) {
                found.push(o);
            }
        }
        let rest = self
            .marks
            .iter()
            .filter(|m| {
                !found
                    .iter()
                    .any(|o| within(extent(&m.points, o.angle), o.area, 2.0 * self.mm))
            })
            .count();
        let (first, others) = found.split_first()?;
        if others.is_empty() || rest > 0 {
            return None;
        }
        let together = others.iter().all(|o| (o.angle - first.angle).abs() < 1.0);
        let angle = if together { first.angle } else { 0.0 };
        let mut area = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
        for o in &found {
            let (u, v) = axes(o.angle);
            let [l, t, r, b] = o.area;
            let corners = [(l, t), (r, t), (l, b), (r, b)].map(|(x, y)| (x * u.0 + y * v.0, x * u.1 + y * v.1));
            area = union(area, extent(&corners, angle));
        }
        Some(Object {
            angle,
            area,
            confidence: found.iter().map(|o| o.confidence).fold(1.0, f32::min),
            rim: area.map(Some),
            sheet: false,
            raised: false,
        })
    }

    /// Uneven light at the border of the glass can look like a mark.
    fn at_end(&self, m: &Mark) -> bool {
        let (w, h) = (self.i.width() as f32 / 2.0, self.i.height() as f32 / 2.0);
        let near = 5.0 * self.mm;
        let [l, t, r, b] = m.area;
        r < near - w || b < near - h || l > w - near || t > h - near
    }

    /// Whether this can be an object on the glass. A picture or a coloured box on a page has the same edges, but usually
    /// something else around it.
    fn alone(&self, o: &Object) -> bool {
        if self.to_content || o.raised {
            return true;
        }
        let Some(largest) = self.marks.iter().max_by(|a, b| a.size().total_cmp(&b.size())) else {
            return true;
        };
        let main = extent(&largest.points, o.angle);
        let gap = 1.5 * self.mm;
        let end = |n: usize| o.rim.get(n).copied().flatten().or(main.get(n).copied()).unwrap_or(0.0);
        let (l, t, r, b) = (end(0) - gap, end(1) - gap, end(2) + gap, end(3) + gap);
        !self.marks.iter().filter(|m| !self.at_end(m)).any(|m| {
            let a = extent(&m.points, o.angle);
            a[2] < l || a[3] < t || a[0] > r || a[1] > b
        })
    }

    /// Checks whether these points have the rim of a rectangular object around them.
    fn rectangle(&self, points: &[Point]) -> Option<Object> {
        let hull = hull(points);
        let edges: Vec<(f32, f32)> = hull
            .iter()
            .zip(hull.iter().cycle().skip(1))
            .map(|(a, b)| {
                let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                (dx.hypot(dy), quarter(-dy.atan2(dx).to_degrees()))
            })
            .collect();
        // The smallest rectangle, and the longest straight parts of the hull in case the glass cuts a corner off
        let mut candidates: Vec<f32> = Vec::new();
        let smallest = edges
            .iter()
            .filter(|e| e.0 > 1.0)
            .map(|(_, a)| {
                let [l, t, r, b] = extent(&hull, *a);
                ((r - l) * (b - t), *a)
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))?;
        candidates.push(smallest.1);
        let mut long = edges.clone();
        long.sort_by(|a, b| b.0.total_cmp(&a.0));
        for (_, a) in long.iter().take(5) {
            if candidates.iter().all(|c| quarter(a - c).abs() > 0.7) {
                candidates.push(*a);
            }
        }
        candidates
            .iter()
            .filter_map(|a| self.fit(*a, &hull, points))
            .max_by(|a, b| a.confidence.total_cmp(&b.confidence))
    }

    fn fit(&self, angle: f32, hull: &[Point], points: &[Point]) -> Option<Object> {
        let area = extent(hull, angle);
        let size = (area[2] - area[0]).min(area[3] - area[1]);
        if size < 9.0 * self.mm {
            return None;
        }
        // First with a wide view inwards, because a shadow can reach far out, then exactly
        let first = self.sides(angle, area, 26, 8, 0.05);
        let turn = common(&first, area)?;
        let mut angle = angle - turn.to_degrees();
        let mut area = self.place(&first, angle, hull);
        let mut sides = self.sides(angle, area, 7, 7, 0.03);
        if let Some(t) = common(&sides, area) {
            angle -= t.to_degrees();
            area = self.place(&sides, angle, hull);
            sides = self.sides(angle, area, 5, 5, 0.02);
            if let Some(t) = common(&sides, area) {
                angle -= t.to_degrees();
            }
            area = self.place(&sides, angle, hull);
        }
        // A speck next to the object moves the outermost mark away from the rim, so look further inwards
        let bold = |s: &Side| s.kind == Kind::Step && s.step > 14.0;
        let clear = |s: &Side| matches!(s.kind, Kind::Step | Kind::Shadow);
        if sides.iter().filter(|s| clear(s)).count() >= 2 {
            let all_bold = sides.iter().filter(|s| clear(s)).all(bold);
            for n in 0..4 {
                if sides.get(n).is_none_or(|s| s.kind != Kind::Unclear) {
                    continue;
                }
                let found = (0..3).find_map(|k| {
                    let mut area = area;
                    if let Some(o) = area.get_mut(n) {
                        *o += if n < 2 { 1.0 } else { -1.0 } * k as f32 * 4.0 * self.mm;
                    }
                    let s = self.side(n, angle, area, (5.0 * self.mm) as i32, 5, 0.02);
                    (clear(&s) && bold(&s) == all_bold).then_some(s)
                });
                if let (Some(s), Some(f)) = (sides.get_mut(n), found) {
                    *s = f;
                }
            }
            area = self.place(&sides, angle, hull);
        }
        let angle = quarter(angle);
        let confidence = self.judge(&sides)?;

        let (w, h) = (self.i.width() as f32, self.i.height() as f32);
        let glass = extent(
            &[
                (-w / 2.0, -h / 2.0),
                (w / 2.0, -h / 2.0),
                (-w / 2.0, h / 2.0),
                (w / 2.0, h / 2.0),
            ],
            angle,
        );
        let mut out = area;
        for (n, s) in sides.iter().enumerate() {
            let (Some(o), Some(g)) = (out.get_mut(n), glass.get(n)) else {
                continue;
            };
            let sign = if n < 2 { -1.0 } else { 1.0 };
            match s.kind {
                // Nothing to see here, but the neighbouring edges tell how far the object goes
                Kind::Unclear | Kind::Glass if !self.at_border(n, angle, area) => {
                    let ends = self.reach(&sides, n, angle, area);
                    if s.kind == Kind::Unclear && !self.implied(&sides, n) {
                        // It may continue up to the end of the glass
                        *o = *g;
                    } else if let Some(e) = ends {
                        *o = sign * (*o * sign).max(e * sign);
                    }
                }
                Kind::Glass => *o = *g,
                _ => {}
            }
        }
        // Clear marks outside of the rim are content, for example a label that sticks out
        let (u, v) = axes(angle);
        let mut beyond = out;
        // Places along the sides in steps of one millimetre
        let mut spots: [Vec<i32>; 4] = Default::default();
        for p in points {
            let (x, y) = (dot(*p, u), dot(*p, v));
            for (n, d) in [out[0] - x, out[1] - y, x - out[2], y - out[3]].into_iter().enumerate() {
                if d > 1.2 * self.mm
                    && self.contrast(*p) > 45.0
                    && let (Some(c), Some(b)) = (spots.get_mut(n), beyond.get_mut(n))
                {
                    c.push((if n % 2 == 0 { y } else { x } / self.mm).round() as i32);
                    *b = if n < 2 {
                        b.min(if n == 0 { x } else { y })
                    } else {
                        b.max(if n == 2 { x } else { y })
                    };
                }
            }
        }
        for ((o, b), c) in out.iter_mut().zip(beyond).zip(&mut spots) {
            c.sort_unstable();
            c.dedup();
            // Dust at the rim is smaller
            if c.windows(4).any(|w| matches!(w, [a, .., b] if b - a <= 4)) {
                *o = b;
            }
        }
        Some(Object {
            angle,
            area: out,
            confidence,
            rim: std::array::from_fn(|n| {
                let clear = |s: &&Side| matches!(s.kind, Kind::Step | Kind::Shadow);
                sides.get(n).filter(clear).and(area.get(n).copied())
            }),
            sheet: sides.iter().all(|s| s.kind == Kind::Shadow),
            raised: sides.iter().any(|s| s.kind == Kind::Shadow),
        })
    }

    /// Largest change around a point, over about one millimetre
    fn contrast(&self, p: Point) -> f32 {
        let d = self.mm / 2.0;
        let at = |x: f32, y: f32| self.sample(p.0 + x, p.1 + y);
        let (a, b, c, e) = (at(-d, 0.0), at(d, 0.0), at(0.0, -d), at(0.0, d));
        (0..3)
            .map(|k| {
                let g = |v: [f32; 3]| v.get(k).copied().unwrap_or(0.0);
                (g(a) - g(b)).abs().max((g(c) - g(e)).abs())
            })
            .fold(0.0, f32::max)
    }

    /// Whether the rim belongs to an object, and how much of it is visible
    fn judge(&self, sides: &[Side; 4]) -> Option<f32> {
        let clear = |s: &Side| matches!(s.kind, Kind::Step | Kind::Shadow);
        let count = |f: &dyn Fn(&Side) -> bool| sides.iter().filter(|s| f(s)).count();
        let (good, printed) = (count(&clear), count(&|s| s.kind == Kind::Printed));
        let unclear = count(&|s| s.kind == Kind::Unclear);
        // An object that stands out does so on every side. Otherwise these are bars or pictures on a page.
        let bold = sides.iter().any(|s| s.kind == Kind::Step && s.step > 14.0);
        if printed > 0 && printed + 1 >= good || bold && unclear > 0 && good < 3 {
            return None;
        }
        let open = (0..4)
            .filter(|n| sides.get(*n).is_some_and(|s| s.kind == Kind::Unclear) && !self.implied(sides, *n))
            .count();
        let enough = match good {
            3 | 4 => true,
            // Two edges need a corner, a second pair at the glass or an end that is really visible
            2 => open == 0 || open + count(&|s| s.kind == Kind::Glass) == 2 && !bold,
            1 => count(&|s| s.kind == Kind::Glass) == 3,
            _ => false,
        };
        let seen: Vec<f32> = sides.iter().filter(|s| clear(s)).map(|s| s.coverage).collect();
        let mean = seen.iter().sum::<f32>() / seen.len().max(1) as f32;
        enough.then_some((mean - 0.1 * (4 - good) as f32).clamp(0.0, 1.0))
    }

    /// Without an edge of its own, but the neighbouring edges end exactly there
    fn implied(&self, sides: &[Side; 4], n: usize) -> bool {
        // Sides 0 and 2 run from top (1) to bottom (3), sides 1 and 3 from left (0) to right (2)
        let end = usize::from(n >= 2);
        let next = [(n + 1) % 4, (n + 3) % 4];
        next.iter().filter_map(|k| sides.get(*k)).any(|s| {
            matches!(s.kind, Kind::Step | Kind::Shadow) && s.step < 14.0 && s.ends.get(end).copied().unwrap_or(false)
        })
    }

    /// Follows the neighbouring edges outwards and returns where the last one ends.
    fn reach(&self, sides: &[Side; 4], n: usize, angle: f32, area: [f32; 4]) -> Option<f32> {
        let (u, v) = axes(angle);
        let sign = if n < 2 { -1.0 } else { 1.0 };
        let start = area.get(n).copied()? - sign * 2.0 * self.mm;
        let (w, h) = (self.i.width() as f32 / 2.0, self.i.height() as f32 / 2.0);
        [(n + 1) % 4, (n + 3) % 4]
            .iter()
            .filter_map(|k| {
                let s = sides.get(*k).filter(|s| matches!(s.kind, Kind::Step | Kind::Shadow))?;
                let (normal, tangent) = match k {
                    0 => ((-u.0, -u.1), v),
                    1 => ((-v.0, -v.1), u),
                    2 => (u, v),
                    _ => (v, u),
                };
                let (mut q, mut last) = (start, None);
                loop {
                    let at = s.line.0 + s.line.1 * q;
                    let place = |d: f32| (tangent.0 * q + normal.0 * (at + d), tangent.1 * q + normal.1 * (at + d));
                    let p = place(0.0);
                    if p.0.abs() > w || p.1.abs() > h {
                        // Continues behind the glass
                        return last.map(|_| q);
                    }
                    let look: Vec<[f32; 3]> = (-4..=4).map(|d| self.along(place(d as f32), tangent)).collect();
                    let seen = look
                        .windows(3)
                        .any(|w| matches!(w, [a, _, c] if change(*a, *c) > self.limit * 0.7));
                    if seen {
                        last = Some(q);
                    } else if (q - last.unwrap_or(start)).abs() > 2.5 * self.mm {
                        return last;
                    }
                    q += sign * 3.0;
                }
            })
            .max_by(|a, b| (a * sign).total_cmp(&(b * sign)))
    }

    /// Takes over the measured edges for this angle, the others stay at the outermost mark.
    fn place(&self, sides: &[Side; 4], angle: f32, hull: &[Point]) -> [f32; 4] {
        let (u, v) = axes(angle);
        let mut out = extent(hull, angle);
        for (n, (s, o)) in sides.iter().zip(out.iter_mut()).enumerate() {
            if !matches!(s.kind, Kind::Unclear | Kind::Glass) {
                *o = dot(s.middle, if n % 2 == 0 { u } else { v });
            }
        }
        out
    }

    fn sides(&self, angle: f32, area: [f32; 4], inwards: i32, outwards: i32, slope: f32) -> [Side; 4] {
        std::array::from_fn(|n| self.side(n, angle, area, inwards, outwards, slope))
    }

    /// Looks for a straight edge along one side: 0 left, 1 top, 2 right, 3 bottom.
    fn side(&self, n: usize, angle: f32, area: [f32; 4], inwards: i32, outwards: i32, slope: f32) -> Side {
        self.edge(n, angle, area, (inwards, outwards, slope), false)
    }

    /// Like `side`. With `partly` an edge counts as well if the glass shows only a part of it.
    fn edge(
        &self,
        n: usize,
        angle: f32,
        area: [f32; 4],
        (inwards, outwards, slope): (i32, i32, f32),
        partly: bool,
    ) -> Side {
        let (u, v) = axes(angle);
        let [l, t, r, b] = area;
        let ((nx, ny), tangent, offset, from, to) = match n {
            0 => ((-u.0, -u.1), v, -l, t, b),
            1 => ((-v.0, -v.1), u, -t, l, r),
            2 => (u, v, r, t, b),
            _ => (v, u, b, l, r),
        };
        let length = to - from;
        let mut out = Side {
            kind: Kind::Unclear,
            at: offset,
            turn: 0.0,
            coverage: 0.0,
            seen: 0.0,
            step: 0.0,
            middle: (0.0, 0.0),
            line: (offset, 0.0),
            ends: [false; 2],
        };
        let place = |q: f32, d: f32| (tangent.0 * q + nx * d, tangent.1 * q + ny * d);
        // Corners may be round
        let skip = (length * 0.04).max(3.0 * self.mm).min(length * 0.2);
        let count = ((length - 2.0 * skip) / 2.5).clamp(24.0, 400.0) as usize;
        let positions: Vec<f32> = (0..count)
            .map(|k| from + skip + (length - 2.0 * skip) * k as f32 / (count - 1) as f32)
            .collect();
        let limit = (self.limit * 0.9).clamp(2.8, 8.0);
        let range = (inwards + outwards + 3) as usize;
        let mut hits: Vec<(f32, f32, usize, f32)> = Vec::new();
        let mut seen = 0usize;
        for (index, q) in positions.iter().enumerate() {
            if !self.on_glass(place(*q, offset)) {
                continue;
            }
            seen += 1;
            let profile: Vec<[f32; 3]> = (0..range)
                .map(|k| self.along(place(*q, offset + k as f32 - inwards as f32 - 1.0), tangent))
                .collect();
            let slopes: Vec<f32> = profile
                .windows(3)
                .map(|w| match w {
                    [a, _, c] => change(*a, *c),
                    _ => 0.0,
                })
                .collect();
            // The strongest two changes, one may be text or the far side of a shadow
            let mut peaks: Vec<(f32, f32)> = slopes
                .windows(3)
                .enumerate()
                .filter_map(|(k, w)| match w {
                    [a, b, c] if *b >= limit && b >= a && b > c => {
                        let bend = a - 2.0 * b + c;
                        let shift = if bend < -0.01 { 0.5 * (a - c) / bend } else { 0.0 };
                        Some((*b, offset + (k as i32 + 1 - inwards) as f32 + shift.clamp(-0.5, 0.5)))
                    }
                    _ => None,
                })
                .collect();
            peaks.sort_by(|a, b| b.0.total_cmp(&a.0));
            hits.extend(peaks.iter().take(3).map(|p| (*q, p.1, index, p.0)));
        }
        out.seen = seen as f32 * (length - 2.0 * skip) / count as f32;
        // The end of the glass hides the rest of the object
        let hidden = if partly {
            out.seen < 40.0 * self.mm
        } else {
            seen * 4 < count || self.at_border(n, angle, area)
        };
        if hidden {
            out.kind = Kind::Glass;
            return out;
        }
        let Some((a, slope, used)) = line(&hits, count, if partly { seen } else { count }, slope, 1.4) else {
            return out;
        };
        let middle = f32::midpoint(from, to);
        out.at = a + slope * middle;
        out.middle = place(middle, out.at);
        out.line = (a, slope);
        out.coverage = used.iter().filter(|x| **x).count() as f32 / seen as f32;
        out.turn = if n == 0 || n == 3 { slope } else { -slope };
        let part = (count / 10).max(2);
        let share = |v: &mut dyn Iterator<Item = &bool>| v.filter(|x| **x).count() * 10 >= part * 6;
        out.ends = [
            share(&mut used.iter().take(part)),
            share(&mut used.iter().rev().take(part)),
        ];

        // What the edge looks like: the middle of all samples hides single letters
        let mut look = [[0f32; 3]; 27];
        for (k, value) in look.iter_mut().enumerate() {
            let all: Vec<[f32; 3]> = positions
                .iter()
                .zip(&used)
                .filter(|(_, used)| **used)
                .map(|(q, _)| self.along(place(*q, a + slope * q + k as f32 - 13.0), tangent))
                .collect();
            for (c, v) in value.iter_mut().enumerate() {
                let mut one: Vec<f32> = all.iter().filter_map(|p| p.get(c).copied()).collect();
                *v = median(&mut one);
            }
        }
        let mean = |r: std::ops::Range<usize>| {
            let part = look.get(r).unwrap_or_default();
            let sum = part
                .iter()
                .fold([0f32; 3], |s, p| [s[0] + p[0], s[1] + p[1], s[2] + p[2]]);
            sum.map(|v| v / part.len().max(1) as f32)
        };
        let (inside, outside) = (mean(0..5), mean(22..27));
        out.step = change(inside, outside);
        // Lines of text are bold, but have gaps. The rim of a dark object has none.
        if out.coverage < 0.5 || out.coverage < 0.8 && !(6.0..14.0).contains(&out.step) {
            return out;
        }
        out.kind = if out.step >= 3.0 {
            Kind::Step
        } else {
            let grey = |p: [f32; 3]| p[0] * 0.3 + p[1] * 0.59 + p[2] * 0.11;
            let values: Vec<f32> = look.iter().map(|p| grey(*p)).collect();
            let dark = (9..19)
                .min_by(|a, b| {
                    let g = |n: &usize| values.get(*n).copied().unwrap_or(255.0);
                    g(a).total_cmp(&g(b))
                })
                .unwrap_or(13);
            let at = |k: usize| values.get(k).copied().unwrap_or(0.0);
            let depth = f32::midpoint(grey(inside), grey(outside)) - at(dark);
            // Where the line fades to a share of its depth, inwards and outwards
            let edge = |level: f32, share: f32, sign: i32| {
                let goal = level - depth * share;
                let mut last = at(dark);
                for j in 1..=9 {
                    let next = at((dark as i32 + sign * j).max(0) as usize);
                    if next >= goal {
                        return j as f32 - (next - goal) / (next - last).max(0.01);
                    }
                    last = next;
                }
                9.0
            };
            // Printed lines are symmetrical, a shadow is sharp at the sheet and soft outside
            let centre = |share: f32| edge(grey(outside), share, 1) - edge(grey(inside), share, -1);
            let skew = (centre(0.25) - centre(0.7)) / 2.0;
            if depth > 1.5 && skew > 0.4 {
                Kind::Shadow
            } else {
                Kind::Printed
            }
        };
        // Torn or wavy edges: move out to the outermost part of the rim
        let mut off: Vec<f32> = Vec::new();
        for (index, _) in positions.iter().enumerate() {
            let best = hits
                .iter()
                .filter(|h| h.2 == index)
                .map(|h| h.1 - a - slope * h.0)
                .filter(|d| d.abs() < 0.8 * self.mm)
                .min_by(|a, b| a.abs().total_cmp(&b.abs()));
            off.extend(best);
        }
        off.sort_by(f32::total_cmp);
        out.at += off.get(off.len() * 95 / 100).copied().unwrap_or(0.0).max(0.0);
        out.middle = place(middle, out.at);
        out
    }

    fn at_border(&self, n: usize, angle: f32, area: [f32; 4]) -> bool {
        let (w, h) = (self.i.width() as f32, self.i.height() as f32);
        let near = 3.0 * self.mm;
        let [l, t, r, b] = area;
        let ((x0, y0), (x1, y1)) = match n {
            0 => ((l, t), (l, b)),
            1 => ((l, t), (r, t)),
            2 => ((r, t), (r, b)),
            _ => ((l, b), (r, b)),
        };
        let (u, v) = axes(angle);
        let part = (0..21)
            .filter(|k| {
                let f = *k as f32 / 20.0;
                let (x, y) = (x0 + (x1 - x0) * f, y0 + (y1 - y0) * f);
                let p = (x * u.0 + y * v.0, x * u.1 + y * v.1);
                let gap = [p.0 + w / 2.0, p.1 + h / 2.0, w / 2.0 - p.0, h / 2.0 - p.1];
                gap.iter().zip(self.strip).any(|(g, s)| *g < near + s)
            })
            .count();
        part >= 17
    }

    fn on_glass(&self, p: Point) -> bool {
        let (w, h) = (self.i.width() as f32, self.i.height() as f32);
        p.0.abs() < w / 2.0 - 4.0 && p.1.abs() < h / 2.0 - 4.0
    }

    /// Mean of five neighbours along the edge, against noise
    fn along(&self, p: Point, t: Point) -> [f32; 3] {
        let mut sum = [0f32; 3];
        for d in [-4.0, -2.0, 0.0, 2.0, 4.0] {
            let c = self.sample(p.0 + t.0 * d, p.1 + t.1 * d);
            sum.iter_mut().zip(c).for_each(|(s, c)| *s += c / 5.0);
        }
        sum
    }

    /// Colour between the pixels, coordinates from the middle of the page
    fn sample(&self, x: f32, y: f32) -> [f32; 3] {
        let (w, h) = (self.i.width() as usize, self.i.height() as usize);
        let (x, y) = (
            (x + self.centre.0).clamp(0.0, w as f32 - 1.0),
            (y + self.centre.1).clamp(0.0, h as f32 - 1.0),
        );
        let (x0, y0) = (x as usize, y as usize);
        let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
        let (fx, fy) = (x.fract(), y.fract());
        let raw = self.i.as_raw();
        std::array::from_fn(|c| {
            let g = |x: usize, y: usize| raw.get((y * w + x) * 3 + c).map_or(255.0, |v| f32::from(*v));
            (g(x0, y0) * (1.0 - fx) + g(x1, y0) * fx) * (1.0 - fy) + (g(x0, y1) * (1.0 - fx) + g(x1, y1) * fx) * fy
        })
    }

    /// Room needed so that this area stays on the turned page, as share of the longer edge
    fn room(&self, [l, t, r, b]: [f32; 4]) -> f32 {
        let (w, h) = (self.i.width() as f32 / 2.0, self.i.height() as f32 / 2.0);
        let over = [-l - w, r - w, -t - h, b - h].into_iter().fold(0.0, f32::max);
        // One pixel more or less is not worth another page size
        if over < 1.0 {
            0.0
        } else {
            (over + 1.0) / (2.0 * w.max(h))
        }
    }

    fn frame(&self, area: [f32; 4]) -> (Option<Frame>, f32) {
        let margin = self.room(area);
        let (w, h) = (self.i.width() as f32, self.i.height() as f32);
        let m = margin * w.max(h);
        let x = |v: f32| ((v + w / 2.0 + m) / (w + 2.0 * m)).clamp(0.0, 1.0);
        let y = |v: f32| ((v + h / 2.0 + m) / (h + 2.0 * m)).clamp(0.0, 1.0);
        let [l, t, r, b] = area;
        let f = [x(l), y(t), x(r), y(b)];
        ((f != [0.0, 0.0, 1.0, 1.0]).then_some(f), margin)
    }

    fn framed(&self, o: &Object) -> Correction {
        let (w, h) = (self.i.width() as f32, self.i.height() as f32);
        // Turning by less costs more sharpness than it is worth
        let angle = if o.angle.abs() < 0.15 { 0.0 } else { o.angle };
        let mut c = Correction {
            found: true,
            angle,
            confidence: o.confidence,
            coloured: self.coloured(o),
            ..Correction::default()
        };
        let [l, t, r, b] = o.area;
        let (width, height) = (r - l, b - t);
        let mut area = o.area;
        let full = 6.0 * self.mm;
        // A4 on Letter glass reaches over its end, and turned back it would not fit into the size of the glass
        let over = SHEETS
            .iter()
            .map(|(a, b)| (a * self.mm, b * self.mm))
            .any(|(a, b)| b > h + full && (width - a).abs() < self.mm && (height - b).abs() < self.mm);
        if width > w - full && height > h - full && (angle == 0.0 || !over) {
            if angle == 0.0 {
                return c;
            }
            // A sheet as large as the glass keeps its exact size
            let (x, y) = (f32::midpoint(l, r), f32::midpoint(t, b));
            area = [x - w / 2.0, y - h / 2.0, x + w / 2.0, y + h / 2.0];
        } else if angle == 0.0 {
            // Without a dark strip at the end of the glass
            let glass = [
                self.strip[0] - w / 2.0,
                self.strip[1] - h / 2.0,
                w / 2.0 - self.strip[2],
                h / 2.0 - self.strip[3],
            ];
            area = [l.max(glass[0]), t.max(glass[1]), r.min(glass[2]), b.min(glass[3])];
        }
        (c.crop, c.margin) = self.frame(area);
        c
    }

    fn coloured(&self, o: &Object) -> bool {
        let (u, v) = axes(o.angle);
        let [l, t, r, b] = o.area;
        let mut bright = Vec::new();
        let mut colour = Vec::new();
        for row in 1..40 {
            for column in 1..40 {
                let (x, y) = (l + (r - l) * column as f32 / 40.0, t + (b - t) * row as f32 / 40.0);
                let p = (x * u.0 + y * v.0, x * u.1 + y * v.1);
                if self.on_glass(p) {
                    let c = self.sample(p.0, p.1);
                    let (low, high) = (c[0].min(c[1]).min(c[2]), c[0].max(c[1]).max(c[2]));
                    bright.push(high);
                    colour.push(high - low);
                }
            }
        }
        median(&mut bright) < 175.0 || median(&mut colour) > 55.0
    }
}

fn change(a: [f32; 3], b: [f32; 3]) -> f32 {
    a.iter().zip(b).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max)
}

fn within(a: [f32; 4], b: [f32; 4], gap: f32) -> bool {
    a[0] > b[0] - gap && a[1] > b[1] - gap && a[2] < b[2] + gap && a[3] < b[3] + gap
}

/// Size of the largest group of connected pixels
fn largest(mut pixels: Vec<(usize, usize)>) -> f32 {
    let mut best = 0f32;
    while let Some(first) = pixels.pop() {
        let mut group = vec![first];
        let (mut l, mut t, mut r, mut b) = (first.0, first.1, first.0, first.1);
        while let Some((x, y)) = group.pop() {
            (l, t, r, b) = (l.min(x), t.min(y), r.max(x), b.max(y));
            pixels.retain(|p| {
                let next = p.0.abs_diff(x) <= 1 && p.1.abs_diff(y) <= 1;
                if next {
                    group.push(*p);
                }
                !next
            });
        }
        best = best.max(((r - l + 1) as f32).hypot((b - t + 1) as f32));
    }
    best
}

/// Same direction modulo a quarter turn, from -45 to 45 degrees
fn quarter(degrees: f32) -> f32 {
    degrees - 90.0 * (degrees / 90.0).round()
}

/// Rotation most of the visible rim agrees on, weighted by length
fn common(sides: &[Side; 4], [l, t, r, b]: [f32; 4]) -> Option<f32> {
    let lengths = [b - t, r - l, b - t, r - l];
    let weigh = |s: &Side, length: f32| s.coverage * s.coverage * length;
    let usable: Vec<(f32, f32)> = sides
        .iter()
        .zip(lengths)
        .filter(|(s, _)| s.coverage >= 0.5 && s.kind != Kind::Glass)
        .map(|(s, l)| (s.turn, weigh(s, l)))
        .collect();
    // One side can be misled by a printed line or a torn edge, so agreement counts
    let near = |turn: f32| usable.iter().filter(move |(t, _)| (t - turn).abs() < 0.004);
    let support = |turn: f32| near(turn).map(|(_, w)| w).sum::<f32>();
    let best = usable
        .iter()
        .max_by(|a, b| support(a.0).total_cmp(&support(b.0)).then(a.1.total_cmp(&b.1)))?
        .0;
    let (sum, total) = near(best).fold((0.0, 0.0), |(s, n), (t, w)| (s + t * w, n + w));
    (total > 0.0).then(|| sum / total)
}

/// Convex hull, counter-clockwise (Andrew's monotone chain)
fn hull(points: &[Point]) -> Vec<Point> {
    let mut p = points.to_vec();
    p.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    p.dedup();
    let chain = |points: &mut dyn Iterator<Item = &Point>| {
        let mut out: Vec<Point> = Vec::new();
        for c in points {
            while let [.., a, b] = out.as_slice() {
                if (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0) > 0.0 {
                    break;
                }
                out.pop();
            }
            out.push(*c);
        }
        out.pop();
        out
    };
    let mut out = chain(&mut p.iter());
    out.extend(chain(&mut p.iter().rev()));
    out
}

/// Straight line `d = a + b * q` that most samples agree on, and which samples those are.
///
/// Hits are position, distance, number of the sample and strength. `visible` of `count` samples lie on the glass.
fn line(
    hits: &[(f32, f32, usize, f32)],
    count: usize,
    visible: usize,
    slope: f32,
    near: f32,
) -> Option<(f32, f32, Vec<bool>)> {
    if hits.len() < 12 {
        return None;
    }
    // Strong changes say more, but a few very strong ones must not outvote a long faint line
    let mut all: Vec<f32> = hits.iter().map(|h| h.3).collect();
    let cap = median(&mut all) * 2.0;
    let score = |a: f32, b: f32| {
        let mut sum = 0.0;
        // The hits of a sample follow each other, only the best one counts
        let mut sample = (usize::MAX, 0f32);
        for (q, d, n, power) in hits {
            if (d - a - b * q).abs() < near {
                let power = power.min(cap);
                if sample.0 != *n {
                    sum += sample.1;
                    sample = (*n, power);
                } else {
                    sample.1 = sample.1.max(power);
                }
            }
        }
        sum + sample.1
    };
    // Pairs with a fixed pattern instead of chance: the same scan always gives the same result
    let mut best: Option<(f32, f32, f32)> = None;
    for k in 0..200usize {
        let (Some(p), Some(r)) = (
            hits.get((k * 7919) % hits.len()),
            hits.get((k * 7919 + hits.len() / 3 + (k * 104_729) % (hits.len() / 3 + 1)) % hits.len()),
        ) else {
            continue;
        };
        if p.2.abs_diff(r.2) * 5 < visible {
            continue;
        }
        let b = (r.1 - p.1) / (r.0 - p.0);
        if b.abs() > slope {
            continue;
        }
        let a = p.1 - b * p.0;
        let n = score(a, b);
        if best.is_none_or(|x| n > x.0) {
            best = Some((n, a, b));
        }
    }
    let (_, mut a, mut b) = best?;
    for near in [near, near * 0.75, near * 0.5, near * 0.5] {
        // f64: positions are up to a thousand pixels, the slope is needed to a hundred thousandth
        let (mut n, mut sq, mut sd, mut sqq, mut sqd) = (0f64, 0f64, 0f64, 0f64, 0f64);
        for (q, d, _, power) in hits.iter().filter(|h| (h.1 - a - b * h.0).abs() < near) {
            let (q, d, k) = (f64::from(*q), f64::from(*d), f64::from(power.min(cap)));
            n += k;
            sq += q * k;
            sd += d * k;
            sqq += q * q * k;
            sqd += q * d * k;
        }
        let det = n * sqq - sq * sq;
        if n <= 0.0 || det.abs() < 1e-3 {
            break;
        }
        b = ((n * sqd - sq * sd) / det) as f32;
        a = ((sd - f64::from(b) * sq) / n) as f32;
    }
    let mut used = vec![false; count];
    for h in hits.iter().filter(|h| (h.1 - a - b * h.0).abs() < near) {
        if let Some(u) = used.get_mut(h.2) {
            *u = true;
        }
    }
    Some((a, b, used))
}
