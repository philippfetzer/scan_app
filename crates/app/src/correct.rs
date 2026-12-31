//! Straightens new scans and cuts them to the size of the object, as far as the user wants it.
use crate::config::{Profile, Settings};
use document::{
    detect::{self, Correction},
    imaging::{self, Findings, Frame, Steps},
    session::Page,
};
use image::RgbImage;

/// Longer edge of the reduced scan for the analysis and the preview
pub const REDUCED: u32 = 1600;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Wish {
    pub profile: Profile,
    pub straighten: bool,
    pub crop: bool,
}

impl Wish {
    pub fn of(s: &Settings) -> Self {
        Self {
            profile: s.profile,
            straighten: s.straighten,
            crop: s.crop,
        }
    }

    /// Looks at a scan that is already stored. `None` if that fails: then the page simply stays as it was scanned.
    pub fn examine(self, jpeg: &[u8], dpi: u32) -> Option<(Findings, Steps)> {
        self.look(jpeg, dpi).map(|l| l.0)
    }

    /// Like [`Wish::examine`], together with the reduced scan, which the preview needs next
    pub fn look(self, jpeg: &[u8], dpi: u32) -> Option<((Findings, Steps), RgbImage)> {
        let work = || {
            let (w, h) = imaging::size(jpeg).ok()?;
            let base = imaging::decode_reduced(jpeg, REDUCED).ok()?;
            Some((self.plan(&base, long_edge(w, h, dpi)), base))
        };
        // Not even a mistake in the analysis may cost the page
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or(None)
    }

    /// First editing steps for a new scan whose longer edge has this length in millimetres
    fn plan(self, i: &RgbImage, long: f32) -> (Findings, Steps) {
        let (findings, found) = detect::examine_scan(i, self.profile != Profile::Document, long);
        let mut s = Steps::default();
        place(&mut s, &found, self.straighten, self.crop, i.dimensions());
        // A white background would spoil photos and coloured objects.
        s.clean = self.profile != Profile::Photo && !findings.blank && !found.coloured;
        (findings, s)
    }
}

/// Longer edge in millimetres
pub fn long_edge(w: u32, h: u32, dpi: u32) -> f32 {
    w.max(h) as f32 / dpi.max(1) as f32 * 25.4
}

/// One of the automatic corrections, switched on or off by the user
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Switch {
    Straighten(bool),
    Crop(bool),
}

/// Changes one correction and keeps the other, which the user may have set by hand. `base` is the reduced scan of this
/// page and only needed to switch something on. `false` if nothing was recognised, then the page stays as it is.
pub fn switch(p: &mut Page, what: Switch, base: Option<&RgbImage>) -> bool {
    let long = long_edge(p.width, p.height, p.dpi);
    let s = &mut p.steps;
    let size = if s.turns % 2 == 1 {
        (p.height, p.width)
    } else {
        (p.width, p.height)
    };
    let turns = s.turns;
    let look = || {
        let quarter = Steps {
            turns,
            ..Steps::default()
        };
        let turned = imaging::render(base?.clone(), &quarter, false);
        Some(detect::examine_scan(&turned, true, long).1)
    };
    let old = (s.angle, s.margin);
    match what {
        Switch::Crop(false) => s.crop = None,
        Switch::Straighten(false) => {
            s.crop = s.crop.map(|f| carried(f, old, (0.0, 0.0), size));
            (s.angle, s.margin) = (0.0, 0.0);
        }
        Switch::Crop(true) => {
            let Some((found, frame)) = look().and_then(|f| Some((f, f.crop?))) else {
                return false;
            };
            // A turned page may need more room than before, or the frame would lose its corners
            s.margin = if s.angle == 0.0 {
                0.0
            } else {
                s.margin.max(found.margin)
            };
            s.crop = Some(carried(frame, (found.angle, found.margin), (s.angle, s.margin), size));
        }
        Switch::Straighten(true) => {
            let Some(found) = look().filter(|f| f.angle != 0.0) else {
                return false;
            };
            let new = (found.angle, found.margin);
            s.crop = s.crop.map(|f| match found.crop {
                // Not placed by hand, so the exact frame can come back
                Some(own) if is_near(carried(own, new, old, size), f) => own,
                _ => carried(f, old, new, size),
            });
            (s.angle, s.margin) = new;
        }
    }
    true
}

fn is_near(a: Frame, b: Frame) -> bool {
    a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.01)
}

fn place(s: &mut Steps, found: &Correction, straighten: bool, crop: bool, size: (u32, u32)) {
    if straighten {
        found.apply(s);
        s.crop = s.crop.filter(|_| crop);
    } else {
        s.angle = 0.0;
        s.margin = 0.0;
        let from = (found.angle, found.margin);
        s.crop = found.crop.filter(|_| crop).map(|f| carried(f, from, (0.0, 0.0), size));
    }
}

/// Frame around the same place after angle and margin of the page have changed
fn carried(f: Frame, from: (f32, f32), to: (f32, f32), (w, h): (u32, u32)) -> Frame {
    if from == to {
        return f;
    }
    let [l, t, r, b] = f;
    let (w, h) = (w.max(1) as f32, h.max(1) as f32);
    let sheet = |margin: f32| (w + 2.0 * margin * w.max(h), h + 2.0 * margin * w.max(h));
    let ((w1, h1), (w2, h2)) = (sheet(from.1), sheet(to.1));
    let (sin, cos) = (from.0 - to.0).to_radians().sin_cos();
    let corners = [(l, t), (r, t), (l, b), (r, b)].map(|(x, y)| {
        let (x, y) = ((x - 0.5) * w1, (y - 0.5) * h1);
        ((x * cos + y * sin) / w2 + 0.5, (y * cos - x * sin) / h2 + 0.5)
    });
    corners.into_iter().fold([1.0, 1.0, 0.0, 0.0], |[l, t, r, b], (x, y)| {
        let (x, y) = (x.clamp(0.0, 1.0), y.clamp(0.0, 1.0));
        [l.min(x), t.min(y), r.max(x), b.max(y)]
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    /// Yellow note on the white lid, turned by 12 degrees
    fn note() -> RgbImage {
        let (sin, cos) = 12f32.to_radians().sin_cos();
        RgbImage::from_fn(1000, 1414, |x, y| {
            let (x, y) = (x as f32 - 420.0, y as f32 - 500.0);
            let (x, y) = (x * cos + y * sin, y * cos - x * sin);
            Rgb(if x.abs() < 220.0 && y.abs() < 310.0 {
                [235, 205, 90]
            } else {
                [250, 250, 250]
            })
        })
    }

    fn share([l, t, r, b]: Frame) -> f32 {
        (r - l) * (b - t)
    }

    #[test]
    fn a_failed_look_changes_nothing() {
        let wish = Wish {
            profile: Profile::Receipt,
            straighten: true,
            crop: true,
        };
        let jpeg = imaging::encode_jpeg(&image::DynamicImage::ImageRgb8(note()), 90).unwrap();
        assert!(wish.examine(&jpeg, 121).is_some_and(|f| f.1.crop.is_some()));
        assert!(wish.examine(&jpeg, 0).is_some());
        assert!(wish.examine(b"damaged", 300).is_none());
    }

    #[test]
    fn every_combination_of_switches_works() {
        let i = note();
        let plan = |straighten, crop| {
            Wish {
                profile: Profile::Receipt,
                straighten,
                crop,
            }
            .plan(&i, 297.0)
            .1
        };
        let both = plan(true, true);
        assert!((both.angle.abs() - 12.0).abs() < 0.5, "{both:?}");
        assert!(both.crop.is_some());
        let straight = plan(true, false);
        assert!((straight.angle - both.angle).abs() < 0.01 && straight.crop.is_none());
        let upright = plan(false, true);
        assert_eq!(upright.angle, 0.0);
        // The box around the turned note: 560 x 698 of 1000 x 1414 pixels
        let part = share(upright.crop.unwrap_or_default());
        assert!((part - 0.276).abs() < 0.02, "{part}");
        assert!(plan(false, false).crop.is_none() && plan(false, false).angle == 0.0);
    }

    fn page_of(i: &RgbImage, steps: Steps) -> Page {
        Page {
            id: String::new(),
            width: i.width(),
            height: i.height(),
            dpi: 121,
            scanned: 0,
            offset: None,
            steps,
            skew: 0.0,
            blank: false,
        }
    }

    #[test]
    fn a_switch_spares_what_was_set_by_hand() {
        // Lies straight, so the detection finds no angle
        let i = RgbImage::from_fn(1000, 1414, |x, y| {
            let note = (280..720).contains(&x) && (480..920).contains(&y);
            Rgb(if note { [40, 60, 120] } else { [250; 3] })
        });
        let hand = Steps {
            angle: 3.0,
            margin: 0.05,
            crop: Some([0.1, 0.1, 0.9, 0.9]),
            ..Steps::default()
        };
        let mut p = page_of(&i, hand.clone());
        assert!(switch(&mut p, Switch::Crop(false), None));
        assert_eq!((p.steps.angle, p.steps.margin, p.steps.crop), (3.0, 0.05, None));
        // The frame fits the angle of the user, not the one that was found
        assert!(switch(&mut p, Switch::Crop(true), Some(&i)));
        assert_eq!(p.steps.angle, 3.0);
        let cut = imaging::render(i.clone(), &p.steps, true);
        let blue = cut.pixels().filter(|p| p.0[2] < 140).count() as f32;
        assert!((blue / (440.0 * 440.0) - 1.0).abs() < 0.03, "{blue}");
        assert!(blue / cut.pixels().len() as f32 > 0.8, "{:?}", p.steps);
        // The frame of the user stays around the same place
        let mut p = page_of(&i, hand.clone());
        assert!(switch(&mut p, Switch::Straighten(false), None));
        assert_eq!((p.steps.angle, p.steps.margin), (0.0, 0.0));
        let [l, t, r, b] = p.steps.crop.unwrap_or_default();
        for (is, at) in [(l, 0.02), (t, 0.04), (r, 0.98), (b, 0.96)] {
            assert!((is - at).abs() < 0.03, "{:?}", p.steps);
        }
        // Nothing to straighten, and without the picture of this page nothing is guessed
        let before = p.steps.clone();
        assert!(!switch(&mut p, Switch::Straighten(true), Some(&i)));
        assert!(!switch(&mut p, Switch::Crop(true), None));
        assert_eq!(p.steps, before);
    }

    #[test]
    fn switching_off_and_on_again_changes_nothing() {
        let i = note();
        let mut p = page_of(&i, Steps::default());
        assert!(switch(&mut p, Switch::Straighten(true), Some(&i)));
        assert!(switch(&mut p, Switch::Crop(true), Some(&i)));
        let both = p.steps.clone();
        assert!((both.angle.abs() - 12.0).abs() < 0.5, "{both:?}");
        for what in [Switch::Straighten, Switch::Crop] {
            assert!(switch(&mut p, what(false), None));
            assert_ne!(p.steps, both);
            assert!(switch(&mut p, what(true), Some(&i)));
            assert_eq!(p.steps, both);
        }
        // Also after a quarter turn, where width and height change places
        let mut p = page_of(
            &i,
            Steps {
                turns: 1,
                ..Steps::default()
            },
        );
        assert!(switch(&mut p, Switch::Crop(true), Some(&i)));
        let part = share(p.steps.crop.unwrap_or_default());
        assert!((part - 0.276).abs() < 0.02, "{part}");
    }
}
