//! Dates, times and numbers follow the region set in Windows, not the language of the app.
pub use document::time::offset;
use document::time::{local, system_time};
use windows_sys::Win32::Globalization::*;

fn text(buffer: &[u16], n: i32) -> String {
    String::from_utf16_lossy(buffer.get(..(n.max(1) - 1) as usize).unwrap_or_default())
}

pub fn date_time(ms: i64, zone: Option<i32>) -> String {
    let s = zone.map_or_else(
        || local(ms),
        |minutes| system_time(ms.saturating_add(i64::from(minutes) * 60000)),
    );
    let (mut d, mut t) = ([0u16; 128], [0u16; 128]);
    let none = std::ptr::null();
    // SAFETY: the buffers are as long as stated, null selects the user's region.
    let (nd, nt) = unsafe {
        (
            GetDateFormatEx(none, DATE_SHORTDATE, &raw const s, none, d.as_mut_ptr(), 128, none),
            GetTimeFormatEx(none, TIME_NOSECONDS, &raw const s, none, t.as_mut_ptr(), 128),
        )
    };
    format!("{} {}", text(&d, nd), text(&t, nt))
}

/// Always 2026-12-29 14.05.33, sortable and valid everywhere
pub fn file_stamp(ms: i64, zone: Option<i32>) -> String {
    let [y, m, d, h, mi, s] = document::pdf::local_time(ms, zone.unwrap_or_else(|| offset(ms)));
    format!("{y:04}-{m:02}-{d:02} {h:02}.{mi:02}.{s:02}")
}

/// One decimal place with the separator of the region
pub fn decimal(v: f64) -> String {
    let mut b = [0u16; 8];
    // SAFETY: the buffer is as long as stated, null selects the user's region.
    let n = unsafe { GetLocaleInfoEx(std::ptr::null(), LOCALE_SDECIMAL, b.as_mut_ptr(), 8) };
    format!("{v:.1}").replace('.', &text(&b, n))
}

/// Letter instead of A4 according to the region set in Windows
pub fn letter_paper() -> bool {
    let mut b = [0u16; 8];
    // SAFETY: the buffer is as long as stated, null selects the user's region.
    let n = unsafe { GetLocaleInfoEx(std::ptr::null(), LOCALE_IPAPERSIZE, b.as_mut_ptr(), 8) };
    matches!(text(&b, n).as_str(), "1" | "5")
}
