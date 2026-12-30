//! Straightens new scans and cuts them to the size of the object, as far as the user wants it.
use crate::config::{Profile, Settings};
use document::{
    detect::{self, Correction},
    imaging::{self, Findings, Frame, Steps},
};
use image::RgbImage;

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
        let work = || {
            let (w, h) = imaging::size(jpeg).ok()?;
            Some(self.plan(&imaging::decode_reduced(jpeg, 1600).ok()?, long_edge(w, h, dpi)))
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

/// Page that is decoded once and may be examined again after quarter turns
pub fn again(s: &mut Steps, base: &RgbImage, long: f32, straighten: bool, crop: bool) {
    let turned = imaging::render(
        base.clone(),
        &Steps {
            turns: s.turns,
            ..Steps::default()
        },
        false,
    );
    let (_, found) = detect::examine_scan(&turned, true, long);
    place(s, &found, straighten, crop, turned.dimensions());
}

fn place(s: &mut Steps, found: &Correction, straighten: bool, crop: bool, size: (u32, u32)) {
    if straighten {
        found.apply(s);
        s.crop = s.crop.filter(|_| crop);
    } else {
        s.angle = 0.0;
        s.margin = 0.0;
        s.crop = found.crop.filter(|_| crop).map(|f| upright(found, f, size));
    }
}

/// Frame around the same object in the page that is not turned
fn upright(c: &Correction, [l, t, r, b]: Frame, (w, h): (u32, u32)) -> Frame {
    let (w, h) = (w.max(1) as f32, h.max(1) as f32);
    let room = c.margin * w.max(h);
    let (sin, cos) = c.angle.to_radians().sin_cos();
    let corners = [(l, t), (r, t), (l, b), (r, b)].map(|(x, y)| {
        let (x, y) = ((x - 0.5) * (w + 2.0 * room), (y - 0.5) * (h + 2.0 * room));
        ((x * cos + y * sin) / w + 0.5, (y * cos - x * sin) / h + 0.5)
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
}
