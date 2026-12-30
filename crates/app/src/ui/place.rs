//! Size and place of our windows. The interface library takes both as they are, even if they do not fit the screen.
use windows_reactor::{WindowConstraints, WindowPlacement};
use windows_sys::Win32::{
    Foundation::{POINT, RECT},
    Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint},
    System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
    UI::{
        HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
        WindowsAndMessaging::GetCursorPos,
    },
};

/// Part of a screen without the taskbar in physical pixels, with its scaling
#[derive(Clone, Copy)]
pub struct Room {
    left: i32,
    top: i32,
    width: i32,
    height: i32,
    scale: f64,
}

impl Room {
    fn of(p: POINT) -> Self {
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let (mut dpi, mut same) = (96, 96);
        // SAFETY: all results have room for what is written.
        unsafe {
            let monitor = MonitorFromPoint(p, MONITOR_DEFAULTTOPRIMARY);
            GetMonitorInfoW(monitor, &raw mut info);
            GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &raw mut dpi, &raw mut same);
        }
        let RECT {
            left,
            top,
            right,
            bottom,
        } = info.rcWork;
        Self {
            left,
            top,
            width: (right - left).max(1),
            height: (bottom - top).max(1),
            scale: f64::from(dpi.max(96)) / 96.0,
        }
    }

    /// The screen on which the user is working
    pub fn at_pointer() -> Self {
        let mut p = POINT::default();
        // SAFETY: `p` has room for the result.
        unsafe { GetCursorPos(&raw mut p) };
        Self::of(p)
    }

    /// The screen with the tray
    pub fn primary() -> Self {
        Self::of(POINT::default())
    }

    fn pixels(&self, v: f64) -> i32 {
        (v * self.scale) as i32
    }

    /// In the middle, but never larger than the room
    pub fn centred(&self, width: f64, height: f64) -> WindowPlacement {
        let (w, h) = (self.pixels(width).min(self.width), self.pixels(height).min(self.height));
        WindowPlacement {
            x: self.left + (self.width - w) / 2,
            y: self.top + (self.height - h) / 2,
            width: w,
            height: h,
            maximized: false,
        }
    }

    /// At the bottom right, but never larger than the room
    pub fn corner(&self, width: f64, height: f64, gap: f64) -> WindowPlacement {
        let gap = self.pixels(gap);
        let w = self.pixels(width).min(self.width - 2 * gap).max(1);
        let h = self.pixels(height).min(self.height - 2 * gap).max(1);
        WindowPlacement {
            x: self.left + self.width - gap - w,
            y: self.top + self.height - gap - h,
            width: w,
            height: h,
            maximized: false,
        }
    }

    /// Smallest size that is useful, unless the screen is even smaller
    pub fn at_least(&self, width: f64, height: f64) -> WindowConstraints {
        let most = |v: i32| (f64::from(v) / self.scale - 16.0).max(1.0);
        WindowConstraints {
            min_width: Some(width.min(most(self.width))),
            min_height: Some(height.min(most(self.height))),
            ..WindowConstraints::default()
        }
    }
}

/// Text size from the accessibility settings of Windows, 1 to 2.25
pub fn text_scale() -> f64 {
    let (mut v, mut n) = (100u32, 4u32);
    let (key, name) = (
        crate::shell::wide(r"Software\Microsoft\Accessibility"),
        crate::shell::wide("TextScaleFactor"),
    );
    // SAFETY: `v` has room for the four bytes stated in `n`.
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&raw mut v).cast(),
            &raw mut n,
        );
    }
    f64::from(v.clamp(100, 225)) / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_stay_inside_the_work_area() {
        // Width, height, taskbar and scaling of common screens
        for (w, h, bar, scale) in [
            (2880, 1800, 96, 2.0),
            (1920, 1080, 72, 1.5),
            (1920, 1080, 48, 1.0),
            (1366, 768, 48, 1.0),
            (1280, 720, 72, 1.5),
            (3840, 2160, 168, 3.5),
        ] {
            let r = Room {
                left: -w,
                top: bar,
                width: w,
                height: h - bar,
                scale,
            };
            for p in [r.centred(1196.0, 788.0), r.corner(372.0, 990.0, 12.0)] {
                assert!(p.x >= r.left && p.y >= r.top, "{w}x{h} {scale}");
                assert!(p.x + p.width <= r.left + r.width && p.y + p.height <= r.top + r.height);
            }
            let least = r.at_least(860.0, 580.0);
            let place = r.centred(1196.0, 788.0);
            assert!(least.min_width.unwrap() * scale <= f64::from(place.width));
            assert!(least.min_height.unwrap() * scale <= f64::from(place.height));
        }
    }
}
