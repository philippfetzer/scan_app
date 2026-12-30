//! Automatic correction on artificial scans: uneven light, soft shadows, noise, dust and JPEG artefacts.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
use document::{
    detect::{self, Correction},
    imaging::{self, Findings, Steps},
};
use image::{DynamicImage, Rgb, RgbImage};

const DPI: f32 = 150.0;

#[derive(Clone, Copy, PartialEq)]
enum Look {
    Empty,
    Text,
    Photo,
    /// Table with an outer frame, printed on the sheet
    Table,
    /// Text inside of a printed frame close to the rim
    Form,
}

#[derive(Clone, Copy)]
struct Thing {
    /// Middle and size in millimetres
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    /// Degrees clockwise
    angle: f32,
    colour: [f32; 3],
    look: Look,
    /// Darkness of the shadow line on the left, top, right and bottom
    shadow: [f32; 4],
    /// Waves of the short sides in millimetres, like a torn receipt
    torn: f32,
}

const WHITE: [f32; 3] = [244.0, 244.0, 241.0];
const LID: [f32; 3] = [246.0, 246.0, 244.0];

impl Default for Thing {
    fn default() -> Self {
        Self {
            x: 90.0,
            y: 120.0,
            w: 105.0,
            h: 148.0,
            angle: 0.0,
            colour: WHITE,
            look: Look::Text,
            shadow: [12.0, 16.0, 30.0, 45.0],
            torn: 0.0,
        }
    }
}

impl Thing {
    fn local(&self, x: f32, y: f32) -> (f32, f32) {
        let (s, c) = self.angle.to_radians().sin_cos();
        let (dx, dy) = (x - self.x, y - self.y);
        (dx * c + dy * s + self.w / 2.0, -dx * s + dy * c + self.h / 2.0)
    }

    /// Ink at a place of the object, 0 to 1
    fn ink(&self, a: f32, b: f32) -> f32 {
        if self.look == Look::Form {
            let (r, z) = (self.w - 10.0, self.h - 10.0);
            let inside = a > 9.8 && a < r + 0.2 && b > 9.8 && b < z + 0.2;
            let frame = inside && (a < 10.2 || a > r - 0.2 || b < 10.2 || b > z - 0.2);
            let text = Thing {
                look: Look::Text,
                ..*self
            }
            .ink(a, b);
            return if frame { 1.0 } else { text };
        }
        let line = |v: f32, at: f32| ((0.25 - (v - at).abs()) * 6.0 + 0.5).clamp(0.0, 1.0);
        match self.look {
            Look::Empty | Look::Form => 0.0,
            Look::Text => {
                let edge = (self.w.min(self.h) * 0.12).max(3.0);
                let row = (b - edge) % 6.0;
                let end = self.w - edge - ((b / 6.0).floor() * 7.3) % (self.w * 0.3);
                let letter = (a * 1.9).fract() < 0.55 && (a / 11.0).fract() > 0.12;
                f32::from(a > edge && a < end && b > edge && b < self.h - edge && row < 2.0 && letter) * 0.85
            }
            Look::Photo => 0.45 + 0.35 * (a * 0.21).sin() * (b * 0.13 + 1.0).cos(),
            Look::Table => {
                let (l, t, r, z) = (20.0, 25.0, self.w - 20.0, self.h - 25.0);
                if a < l - 0.5 || a > r + 0.5 || b < t - 0.5 || b > z + 0.5 {
                    return 0.0;
                }
                let v = (0..=4)
                    .map(|k| line(a, l + (r - l) * k as f32 / 4.0))
                    .fold(0.0, f32::max);
                let h = (0..=12)
                    .map(|k| line(b, t + (z - t) * k as f32 / 12.0))
                    .fold(0.0, f32::max);
                v.max(h) * 0.9
            }
        }
    }
}

const A4: (f32, f32) = (210.0, 297.0);
const LETTER: (f32, f32) = (215.9, 279.4);

struct Scene {
    things: Vec<Thing>,
    lid: [f32; 3],
    /// Darkness of a broad shadow from the left
    side_shadow: f32,
    /// How much darker the lid is towards the left and top
    lid_shadow: f32,
    /// Width of a dark strip on the right in millimetres
    strip: f32,
    dust: usize,
    dpi: f32,
    /// Size of the glass in millimetres
    glass: (f32, f32),
}

fn scene(things: Vec<Thing>) -> Scene {
    Scene {
        things,
        lid: LID,
        side_shadow: 0.0,
        lid_shadow: 0.0,
        strip: 0.0,
        dust: 25,
        dpi: DPI,
        glass: A4,
    }
}

/// Evenly spread from -0.5 to 0.5, the same on every run
fn noise(x: u32, y: u32, k: u32) -> f32 {
    let mut v = (u64::from(x) << 34 | u64::from(y) << 8 | u64::from(k)).wrapping_add(0x9e37_79b9_7f4a_7c15);
    v = (v ^ (v >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    v = (v ^ (v >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    ((v ^ (v >> 31)) & 0xffff) as f32 / 65535.0 - 0.5
}

impl Scene {
    fn scan(&self) -> RgbImage {
        let mm = self.dpi / 25.4;
        let (w, h) = ((self.glass.0 * mm).round() as u32, (self.glass.1 * mm).round() as u32);
        let dust: Vec<(f32, f32, f32)> = (0..self.dust as u32)
            .map(|n| {
                (
                    (noise(n, 1, 7) + 0.5) * 210.0,
                    (noise(n, 2, 7) + 0.5) * 297.0,
                    0.1 + (noise(n, 3, 7) + 0.5) * 0.35,
                )
            })
            .collect();
        let mut i = RgbImage::from_fn(w, h, |px, py| {
            let (x, y) = ((px as f32 + 0.5) / mm, (py as f32 + 0.5) / mm);
            let mut c = self.lid.map(|v| v - self.lid_shadow * (-x.min(y) / 30.0).exp());
            for t in &self.things {
                let (a, b) = t.local(x, y);
                let wave = t.torn * (a * 1.7).sin() * (a * 0.6).cos();
                // Distance to each side, positive outside
                let d = [-a, -b + wave, a - t.w, b - t.h + wave];
                let outside = d.iter().copied().fold(f32::MIN, f32::max);
                let cover = (0.5 - outside * mm / 1.4).clamp(0.0, 1.0);
                if outside > 0.0 {
                    // Fades around the corners as well
                    let away = d.iter().filter(|d| **d > 0.0).map(|d| d * d).sum::<f32>().sqrt();
                    let deep = d
                        .iter()
                        .zip(t.shadow)
                        .filter(|(d, _)| **d > 0.0)
                        .map(|(_, s)| s * (-away / 0.45).exp())
                        .fold(0.0, f32::max);
                    c = c.map(|v| v - deep);
                }
                if cover > 0.0 {
                    let ink = t.ink(a, b);
                    for (v, own) in c.iter_mut().zip(t.colour) {
                        let own = own * (1.0 - ink) + 35.0 * ink;
                        *v = *v * (1.0 - cover) + own * cover;
                    }
                }
            }
            // Lamp and gap under the lid
            let light = 1.0 - 0.03 * (x / 210.0) - 0.02 * ((y - 150.0) / 150.0).powi(2);
            let gap = self.side_shadow * (-x / 18.0).exp();
            let speck = dust.iter().any(|(a, b, r)| (x - a).hypot(y - b) < *r);
            Rgb(std::array::from_fn(|k| {
                let mut v = c[k] * light - gap + noise(px, py, k as u32) * 7.0;
                if speck {
                    v -= 90.0;
                }
                if x > self.glass.0 - self.strip {
                    v = 45.0 + noise(px, py, 9) * 6.0;
                }
                v.clamp(0.0, 255.0) as u8
            }))
        });
        // The scanner delivers JPEG
        let jpeg = imaging::encode_jpeg(&DynamicImage::ImageRgb8(std::mem::take(&mut i)), 88).unwrap();
        imaging::decode(&jpeg).unwrap()
    }

    fn look(&self) -> (Findings, Correction) {
        detect::examine(&self.scan(), false)
    }
}

/// Corners of the object after the correction, in millimetres of the finished page, and the size of that page.
/// Uses the same formulas as `imaging::render`.
fn result(t: &Thing, c: &Correction) -> ([(f32, f32); 4], (f32, f32)) {
    result_on(A4, t, c)
}

fn result_on((w, h): (f32, f32), t: &Thing, c: &Correction) -> ([(f32, f32); 4], (f32, f32)) {
    let m = c.margin * h;
    let (s, k) = c.angle.to_radians().sin_cos();
    let [l, top, r, b] = c.crop.unwrap_or([0.0, 0.0, 1.0, 1.0]);
    let (cw, ch) = (w + 2.0 * m, h + 2.0 * m);
    let (os, oc) = t.angle.to_radians().sin_cos();
    let corners = [(-0.5, -0.5), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)].map(|(a, b)| {
        let (a, b) = (a * t.w, b * t.h);
        let (x, y) = (t.x + a * oc - b * os - w / 2.0, t.y + a * os + b * oc - h / 2.0);
        (x * k - y * s + cw / 2.0 - l * cw, x * s + y * k + ch / 2.0 - top * ch)
    });
    (corners, ((r - l) * cw, (b - top) * ch))
}

/// Error in degrees, and in millimetres how much is cut off and how much is left over
fn errors(t: &Thing, c: &Correction) -> (f32, f32, f32) {
    errors_on(A4, t, c)
}

fn errors_on(glass: (f32, f32), t: &Thing, c: &Correction) -> (f32, f32, f32) {
    let mut angle = (c.angle + t.angle).rem_euclid(90.0);
    if angle > 45.0 {
        angle -= 90.0;
    }
    let (corners, (w, h)) = result_on(glass, t, c);
    let x = corners.map(|c| c.0);
    let y = corners.map(|c| c.1);
    let min = |v: [f32; 4]| v.into_iter().fold(f32::MAX, f32::min);
    let max = |v: [f32; 4]| v.into_iter().fold(f32::MIN, f32::max);
    let gaps = [min(x), min(y), w - max(x), h - max(y)];
    (
        angle.abs(),
        gaps.iter().map(|g| -g).fold(0.0, f32::max),
        gaps.iter().copied().fold(0.0, f32::max),
    )
}

/// Prints one line per case, collects all failures.
#[derive(Default)]
struct Report {
    /// Lid that may stay around the object in millimetres, on top of the usual one
    loose: f32,
    worst: (f32, f32, f32),
    failed: Vec<String>,
}

impl Report {
    fn check(&mut self, name: &str, t: &Thing, c: &Correction) {
        let e = errors(t, c);
        println!(
            "{name}: angle {:.3}, cut {:.2} mm, left {:.2} mm, confidence {:.2}",
            e.0, e.1, e.2, c.confidence
        );
        if !c.found || e.0 > 0.2 || e.1 > 0.5 || e.2 > 1.0 + t.torn + self.loose {
            self.failed.push(format!("{name}: {e:?} {c:?}"));
        } else {
            self.worst = (self.worst.0.max(e.0), self.worst.1.max(e.1), self.worst.2.max(e.2));
        }
    }

    fn done(self) {
        println!("worst: {:?}", self.worst);
        assert!(self.failed.is_empty(), "{:#?}", self.failed);
    }
}

#[test]
fn white_paper_on_white_lid_at_any_angle() {
    let mut r = Report::default();
    for angle in [
        -44.0, -30.0, -17.5, -8.0, -3.0, -0.6, 0.0, 0.4, 2.0, 6.5, 13.0, 25.0, 38.0, 44.0,
    ] {
        let t = Thing {
            angle,
            ..Thing::default()
        };
        r.check(&format!("A6 {angle}"), &t, &scene(vec![t]).look().1);
    }
    r.done();
}

#[test]
fn faint_shadows() {
    // A side without any shadow is only known from the ends of its neighbours
    let mut r = Report {
        loose: 1.0,
        ..Report::default()
    };
    for (name, shadow) in [
        ("weak", [8.0, 9.0, 12.0, 14.0]),
        ("three sides", [0.0, 12.0, 20.0, 30.0]),
        ("two sides", [0.0, 0.0, 22.0, 30.0]),
    ] {
        for angle in [0.0, 5.0, -21.0] {
            let t = Thing {
                angle,
                shadow,
                ..Thing::default()
            };
            let c = scene(vec![t]).look().1;
            // At the limit of what is visible, leaving the page alone is fine. A wrong frame is not.
            if name == "weak" && !c.found {
                println!("{name} {angle}: not found");
                assert_eq!((c.crop, c.angle), (None, -angle));
                continue;
            }
            r.check(&format!("{name} {angle}"), &t, &c);
        }
    }
    r.done();
}

#[test]
fn cards_receipts_and_photos() {
    let mut r = Report::default();
    let card = Thing {
        w: 85.6,
        h: 54.0,
        x: 70.0,
        y: 60.0,
        ..Thing::default()
    };
    for angle in [0.0, -4.0, 12.0, 41.0] {
        for (name, colour) in [
            ("dark card", [35.0, 40.0, 60.0]),
            ("red card", [190.0, 40.0, 45.0]),
            ("cream card", [238.0, 228.0, 200.0]),
        ] {
            let t = Thing { angle, colour, ..card };
            r.check(&format!("{name} {angle}"), &t, &scene(vec![t]).look().1);
        }
        let t = Thing {
            w: 57.0,
            h: 210.0,
            x: 100.0,
            y: 140.0,
            angle: angle / 2.0,
            torn: 0.35,
            ..Thing::default()
        };
        r.check(&format!("receipt {}", angle / 2.0), &t, &scene(vec![t]).look().1);
        let t = Thing {
            w: 150.0,
            h: 100.0,
            x: 105.0,
            y: 130.0,
            angle,
            look: Look::Photo,
            ..Thing::default()
        };
        r.check(&format!("photo {angle}"), &t, &scene(vec![t]).look().1);
    }
    r.done();
}

#[test]
fn difficult_glass() {
    let mut r = Report::default();
    let t = Thing {
        angle: 7.0,
        ..Thing::default()
    };
    let mut s = scene(vec![t]);
    s.side_shadow = 70.0;
    r.check("shadow at one side", &t, &s.look().1);
    s.side_shadow = 0.0;
    s.strip = 2.0;
    r.check("dark strip", &t, &s.look().1);
    s.strip = 0.0;
    s.dust = 150;
    let c = s.look().1;
    let (angle, cut, _) = errors(&t, &c);
    // A few larger specks may stay in the frame, they could be content
    assert!(c.found && angle < 0.2 && cut < 0.5, "much dust: {c:?}");
    s.dust = 25;
    s.lid = [12.0, 12.0, 13.0];
    r.check("open lid", &t, &s.look().1);
    // Pushed into the corner of the glass
    let t = Thing {
        x: 52.5,
        y: 74.0,
        ..Thing::default()
    };
    r.check("in the corner", &t, &scene(vec![t]).look().1);
    // Nearly as large as the glass and quite crooked: the corners need more room than the page has
    let t = Thing {
        x: 105.0,
        y: 148.0,
        w: 148.0,
        h: 210.0,
        angle: 17.0,
        ..Thing::default()
    };
    r.check("A5 turned", &t, &scene(vec![t]).look().1);
    let t = Thing {
        w: 21.0,
        h: 27.0,
        colour: [90.0, 120.0, 160.0],
        look: Look::Empty,
        angle: 9.0,
        ..Thing::default()
    };
    r.check("stamp", &t, &scene(vec![t]).look().1);
    r.done();
}

#[test]
fn objects_reaching_over_the_glass_keep_everything() {
    for (angle, x) in [(0.0, 30.0), (12.0, 35.0), (-25.0, 40.0)] {
        for colour in [WHITE, [60.0, 90.0, 140.0]] {
            let t = Thing {
                x,
                angle,
                colour,
                ..Thing::default()
            };
            let (_, c) = scene(vec![t]).look();
            let (corners, (w, h)) = result(&t, &c);
            // Everything on the glass has to stay. The part behind the edge was never scanned.
            let (s, k) = t.angle.to_radians().sin_cos();
            for a in 0..=20 {
                for b in 0..=20 {
                    let (a, b) = (a as f32 / 20.0, b as f32 / 20.0);
                    let (dx, dy) = ((a - 0.5) * t.w, (b - 0.5) * t.h);
                    let glass = (t.x + dx * k - dy * s, t.y + dx * s + dy * k);
                    if glass.0 < 0.0 {
                        continue;
                    }
                    let mix = |f: fn((f32, f32)) -> f32| {
                        let [p, q, r, z] = corners.map(f);
                        (p * (1.0 - a) + q * a) * (1.0 - b) + (z * (1.0 - a) + r * a) * b
                    };
                    let (px, py) = (mix(|c| c.0), mix(|c| c.1));
                    assert!(
                        px > -0.6 && py > -0.6 && px < w + 0.6 && py < h + 0.6,
                        "{angle} {x}: {px} {py} of {w} {h}, {c:?}"
                    );
                }
            }
            println!("over the glass {angle}: found {}, page {w:.0} x {h:.0} mm", c.found);
        }
    }
}

#[test]
fn full_pages_stay_as_they_are() {
    let page = Thing {
        x: 105.0,
        y: 148.5,
        w: 210.0,
        h: 297.0,
        ..Thing::default()
    };
    for look in [Look::Text, Look::Table, Look::Empty] {
        for (dx, dy) in [(0.0, 0.0), (2.0, 1.5), (-1.0, 3.0)] {
            let t = Thing {
                look,
                x: page.x + dx,
                y: page.y + dy,
                ..page
            };
            let (f, c) = scene(vec![t]).look();
            assert_eq!((c.crop, c.angle, c.margin), (None, 0.0, 0.0), "{dx} {dy} {c:?}");
            assert_eq!(f.blank, look == Look::Empty);
        }
    }
    // Crooked: straightened, but still exactly A4
    for angle in [-2.5, -1.0, 0.7, 1.8, 4.0] {
        for look in [Look::Text, Look::Table] {
            let t = Thing { angle, look, ..page };
            let (_, c) = scene(vec![t]).look();
            println!("full page {angle}: {c:?}");
            assert!((c.angle + angle).abs() < 0.25, "{angle}: {c:?}");
            let (_, (w, h)) = result(&t, &c);
            assert!(
                (w - 210.0).abs() < 1.0 && (h - 297.0).abs() < 1.0 || c.crop.is_none(),
                "{w} {h}"
            );
        }
    }
}

#[test]
fn text_without_a_rim_is_only_straightened() {
    for angle in [0.0, -1.5, 3.0] {
        let t = Thing {
            x: 105.0,
            y: 148.5,
            w: 190.0,
            h: 270.0,
            angle,
            colour: LID,
            shadow: [0.0; 4],
            ..Thing::default()
        };
        let (f, c) = scene(vec![t]).look();
        assert!(!c.found && c.crop.is_none(), "{c:?}");
        assert!((f.angle + angle).abs() < 0.25, "{angle}: {c:?}");
    }
}

#[test]
fn pictures_and_bars_on_a_page_are_not_objects() {
    let page = Thing {
        x: 105.0,
        y: 148.5,
        w: 209.0,
        h: 296.0,
        colour: LID,
        shadow: [0.0; 4],
        ..Thing::default()
    };
    let on_page = |x: f32, y: f32, w: f32, h: f32, colour: [f32; 3]| Thing {
        x,
        y,
        w,
        h,
        colour,
        look: Look::Empty,
        shadow: [0.0; 4],
        ..Thing::default()
    };
    let photo = on_page(105.0, 90.0, 120.0, 80.0, [90.0, 110.0, 90.0]);
    let head = on_page(105.0, 20.0, 180.0, 12.0, [40.0, 70.0, 140.0]);
    let foot = on_page(105.0, 280.0, 180.0, 5.0, [40.0, 70.0, 140.0]);
    for things in [vec![page, photo], vec![page, head, foot], vec![page, head]] {
        let (_, c) = scene(things).look();
        assert!(c.crop.is_none() && c.angle == 0.0, "{c:?}");
    }
}

#[test]
fn empty_glass() {
    for dust in [0, 25, 200] {
        let mut s = scene(vec![]);
        s.dust = dust;
        let (_, c) = s.look();
        assert_eq!(c, Correction::default(), "{dust}");
    }
    let mut s = scene(vec![]);
    s.strip = 2.5;
    s.side_shadow = 60.0;
    assert_eq!(s.look().1, Correction::default());
}

#[test]
fn several_objects_share_one_frame() {
    let a = Thing {
        x: 60.0,
        y: 60.0,
        w: 85.6,
        h: 54.0,
        colour: [40.0, 60.0, 120.0],
        ..Thing::default()
    };
    let b = Thing {
        x: 140.0,
        y: 180.0,
        w: 90.0,
        h: 130.0,
        look: Look::Photo,
        ..a
    };
    for (first, second) in [(0.0, 0.0), (3.0, -6.0), (4.0, 4.0)] {
        let (a, b) = (Thing { angle: first, ..a }, Thing { angle: second, ..b });
        let (_, c) = scene(vec![a, b]).look();
        assert!(c.found && c.crop.is_some(), "{first} {second} {c:?}");
        for t in [a, b] {
            let (corners, (w, h)) = result(&t, &c);
            assert!(
                corners
                    .iter()
                    .all(|(x, y)| *x > -0.5 && *y > -0.5 && *x < w + 0.5 && *y < h + 0.5),
                "{corners:?} {w} {h}"
            );
        }
        if first == second {
            assert!((c.angle + first).abs() < 0.2);
        }
    }
}

#[test]
fn finished_page_has_the_size_of_the_object() {
    let t = Thing {
        w: 85.6,
        h: 54.0,
        angle: 28.0,
        x: 60.0,
        y: 55.0,
        colour: [35.0, 90.0, 160.0],
        ..Thing::default()
    };
    let mut s = scene(vec![t]);
    s.dpi = 300.0;
    let scan = s.scan();
    let (_, c) = detect::examine(&scan, false);
    assert!(c.coloured);
    let mut steps = Steps::default();
    c.apply(&mut steps);
    let jpeg = imaging::encode_jpeg(&DynamicImage::ImageRgb8(scan), 92).unwrap();
    let page = document::export::pdf_page(&jpeg, &steps, 300, document::export::Quality::Medium, None).unwrap();
    let mm = |points: f32| points / 72.0 * 25.4;
    println!("card in the PDF: {:.2} x {:.2} mm", mm(page.size.0), mm(page.size.1));
    assert!((mm(page.size.0) - 85.6).abs() < 0.6 && (mm(page.size.1) - 54.0).abs() < 0.6);
    // No lid in the corners
    let i = document::export::finished(&jpeg, &steps).unwrap();
    for (x, y) in [
        (12, 12),
        (i.width() - 13, 12),
        (12, i.height() - 13),
        (i.width() - 13, i.height() - 13),
    ] {
        assert!(i.get_pixel(x, y).0[0] < 120, "{:?}", i.get_pixel(x, y));
    }
}

#[test]
fn a_jpeg_shrunk_by_windows_matches_the_full_picture() {
    let big = RgbImage::from_fn(2480, 3508, |x, y| {
        let line = (x / 40 + y / 60) % 2 == 0;
        Rgb(if line {
            [30, 60, (x / 10) as u8]
        } else {
            [250, 250, 248]
        })
    });
    let jpeg = imaging::encode_jpeg(&image::DynamicImage::ImageRgb8(big), 90).unwrap();
    for edge in [200, 480, 1600, 5000] {
        let (a, b) = (
            imaging::decode_reduced(&jpeg, edge).unwrap(),
            imaging::shrink(imaging::decode(&jpeg).unwrap(), edge),
        );
        assert_eq!(a.dimensions(), b.dimensions());
        let off: u64 = a.iter().zip(b.iter()).map(|(a, b)| u64::from(a.abs_diff(*b))).sum();
        assert!(off / (a.len() as u64) < 4, "{edge}: {}", off / a.len() as u64);
    }
    assert!(
        imaging::decode_reduced(&jpeg[..jpeg.len() / 9], 480).is_ok()
            == imaging::decode(&jpeg[..jpeg.len() / 9]).is_ok()
    );
}

/// Seen on a real scan: white paper and lid are both overexposed, so only a trace of the rim is left, and the printed
/// frame is the most prominent rectangle.
#[test]
fn crooked_form_keeps_its_margins() {
    for angle in [-13.0, -8.4, -5.0, 3.0, 8.4, 12.0] {
        let t = Thing {
            x: 105.0 + angle * 0.4,
            y: 149.0,
            w: 210.0,
            h: 297.0,
            angle,
            colour: [285.0; 3],
            look: Look::Form,
            shadow: [60.0, 60.0, 45.0, 50.0],
            ..Thing::default()
        };
        let mut s = scene(vec![t]);
        s.lid = [285.0; 3];
        s.lid_shadow = 45.0;
        let (_, c) = s.look();
        let e = errors(&t, &c);
        println!("form {angle}: {e:?} {c:?}");
        assert!(e.0 < 0.2, "{angle}: {c:?}");
        // Either exactly the sheet, or no frame at all, but never the printed one
        assert!(c.crop.is_none() || e.1 < 1.0 && e.2 < 1.0, "{angle}: {e:?} {c:?}");
        // Beyond that the glass shows too little of the rim
        assert!(c.found || angle.abs() > 10.0, "{angle}: {c:?}");
    }
}

/// The size of the glass and of the sheet differ between countries. A frame may only be a size that is certain.
#[test]
fn letter_and_a4_are_not_mixed_up() {
    for (glass, sheet, angle, found) in [
        (LETTER, LETTER, -8.4, true),
        (LETTER, LETTER, -4.0, true),
        (LETTER, LETTER, 6.0, false),
        (LETTER, A4, 10.0, true),
        (A4, LETTER, -6.0, true),
        (A4, LETTER, 4.0, false),
    ] {
        let t = Thing {
            x: glass.0 / 2.0 + angle * 0.4,
            y: glass.1 / 2.0 + 0.5,
            w: sheet.0,
            h: sheet.1,
            angle,
            colour: [285.0; 3],
            shadow: [60.0, 60.0, 45.0, 50.0],
            ..Thing::default()
        };
        let mut s = scene(vec![t]);
        s.glass = glass;
        s.lid = [285.0; 3];
        s.lid_shadow = 45.0;
        let c = s.look().1;
        let e = errors_on(glass, &t, &c);
        println!("{glass:?} {sheet:?} {angle}: {e:?} {c:?}");
        assert!(e.0 < 0.2, "{angle}: {c:?}");
        assert!(c.crop.is_none() || e.1 < 1.0 && e.2 < 1.0, "{angle}: {e:?} {c:?}");
        // Both sizes would fit in the other cases, or no rim is visible
        assert!(c.found || !found, "{angle}: {c:?}");
    }
}

/// Lines on a page of 1240 x 1754 pixels
fn drawing(lines: &[[f32; 4]]) -> RgbImage {
    RgbImage::from_fn(1240, 1754, |x, y| {
        let ink = lines.iter().any(|[ax, ay, bx, by]| {
            let (dx, dy, px, py) = (bx - ax, by - ay, x as f32 - ax, y as f32 - ay);
            let k = ((px * dx + py * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
            (px - k * dx).hypot(py - k * dy) < 3.0
        });
        Rgb(if ink { [40; 3] } else { [246, 246, 244] })
    })
}

#[test]
fn drawings_and_signatures_do_not_turn_a_page() {
    let up = |rows: usize, slope: f32| -> Vec<[f32; 4]> {
        (0..rows)
            .map(|r| 400.0 + 60.0 * r as f32)
            .map(|y| [300.0, y, 900.0, y - 600.0 * slope])
            .collect()
    };
    let star = vec![
        [300.0, 700.0, 900.0, 560.0],
        [300.0, 560.0, 900.0, 700.0],
        [600.0, 300.0, 600.0, 900.0],
    ];
    for lines in [up(1, 0.2), up(1, 0.09), up(2, 0.09), up(5, 0.2), star] {
        let (f, c) = detect::examine(&drawing(&lines), false);
        assert_eq!((f.angle, c), (0.0, Correction::default()), "{lines:?}");
    }
    // Many parallel lines are a page that was put on the glass like that
    for (rows, slope) in [(5, 0.04f32), (12, 0.09), (18, 0.2)] {
        let (f, c) = detect::examine(&drawing(&up(rows, slope)), false);
        let expected = slope.atan().to_degrees();
        assert!((f.angle - expected).abs() < 0.25 && c.angle == f.angle, "{rows}: {f:?}");
    }
}

#[test]
fn a_picture_with_text_around_it_is_a_page() {
    let on_page = |x: f32, y: f32, w: f32, h: f32, colour: [f32; 3]| Thing {
        x,
        y,
        w,
        h,
        colour,
        look: Look::Empty,
        shadow: [0.0; 4],
        ..Thing::default()
    };
    let page = on_page(105.0, 148.5, 209.0, 296.0, LID);
    let photo = on_page(105.0, 130.0, 150.0, 180.0, [90.0, 110.0, 90.0]);
    let note = on_page(105.0, 130.0, 150.0, 180.0, [225.0, 228.0, 232.0]);
    let number = on_page(105.0, 285.0, 3.5, 2.5, [40.0; 3]);
    let line = on_page(60.0, 260.0, 60.0, 2.0, [60.0; 3]);
    for things in [
        vec![page, photo, number],
        vec![page, photo, line],
        vec![page, note, line],
    ] {
        let mut s = scene(things);
        s.dust = 5;
        assert_eq!(s.look().1, Correction::default());
    }
    // Without anything else it is a photo on the glass, and with something else if the user says so
    assert!(scene(vec![page, photo]).look().1.crop.is_some());
    let i = scene(vec![page, photo, line]).scan();
    assert!(detect::examine(&i, true).1.crop.is_some());
}
