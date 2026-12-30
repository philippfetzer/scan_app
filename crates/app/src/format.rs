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

/// Only the day, on this PC
pub fn date(ms: i64) -> String {
    let (s, mut d, none) = (local(ms), [0u16; 128], std::ptr::null());
    // SAFETY: the buffer is as long as stated, null selects the user's region.
    let n = unsafe { GetDateFormatEx(none, DATE_SHORTDATE, &raw const s, none, d.as_mut_ptr(), 128, none) };
    text(&d, n)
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

/// For example 72 %, 72% or %72, depending on the region
pub fn percent(v: u32) -> String {
    let setting = |which| {
        let mut b = [0u16; 8];
        // SAFETY: the buffer is as long as stated, null selects the user's region.
        let n = unsafe { GetLocaleInfoEx(std::ptr::null(), which, b.as_mut_ptr(), 8) };
        text(&b, n)
    };
    arrange(v, &setting(LOCALE_SPERCENT), &setting(LOCALE_IPOSITIVEPERCENT))
}

fn arrange(v: u32, sign: &str, order: &str) -> String {
    let sign = if sign.is_empty() { "%" } else { sign };
    // The number and its sign must not end up on two lines
    match order {
        "1" => format!("{v}{sign}"),
        "2" => format!("{sign}{v}"),
        "3" => format!("{sign}\u{a0}{v}"),
        _ => format!("{v}\u{a0}{sign}"),
    }
}

/// Letter instead of A4 according to the region set in Windows
pub fn letter_paper() -> bool {
    let mut b = [0u16; 8];
    // SAFETY: the buffer is as long as stated, null selects the user's region.
    let n = unsafe { GetLocaleInfoEx(std::ptr::null(), LOCALE_IPAPERSIZE, b.as_mut_ptr(), 8) };
    matches!(text(&b, n).as_str(), "1" | "5")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn percent_follows_the_region() {
        // German, English, Turkish, Basque
        assert_eq!(arrange(72, "%", "0"), "72\u{a0}%");
        assert_eq!(arrange(72, "%", "1"), "72%");
        assert_eq!(arrange(72, "%", "2"), "%72");
        assert_eq!(arrange(72, "", "3"), "%\u{a0}72");
        assert!(percent(5).contains('5'));
    }
}
