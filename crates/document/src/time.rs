//! Windows local time at capture.
use windows_sys::Win32::{Foundation::*, System::Time::*};
pub fn system_time(ms: i64) -> SYSTEMTIME {
    // 100 ns steps since 1601
    let t = (ms.saturating_add(11_644_473_600_000))
        .saturating_mul(10_000)
        .cast_unsigned();
    let f = FILETIME {
        dwLowDateTime: t as u32,
        dwHighDateTime: (t >> 32) as u32,
    };
    let mut s = SYSTEMTIME::default();
    // SAFETY: both structs are valid for the call.
    unsafe { FileTimeToSystemTime(&raw const f, &raw mut s) };
    s
}

pub fn local(ms: i64) -> SYSTEMTIME {
    let (utc, mut s) = (system_time(ms), SYSTEMTIME::default());
    // SAFETY: both structs are valid, null selects the current time zone.
    if unsafe { SystemTimeToTzSpecificLocalTime(std::ptr::null(), &raw const utc, &raw mut s) } == 0 {
        return utc;
    }
    s
}

/// Difference between local time and UTC at that moment in minutes
pub fn offset(ms: i64) -> i32 {
    let minutes = |s: SYSTEMTIME| {
        let mut f = FILETIME::default();
        // SAFETY: both structs are valid for the call.
        unsafe { SystemTimeToFileTime(&raw const s, &raw mut f) };
        ((u64::from(f.dwHighDateTime) << 32 | u64::from(f.dwLowDateTime)) / 600_000_000) as i64
    };
    (minutes(local(ms)) - minutes(system_time(ms))) as i32
}
