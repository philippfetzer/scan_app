//! Shared by the tests that let Windows draw a PDF.
use std::sync::Once;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};

unsafe extern "C" {
    fn atexit(call: extern "C" fn()) -> i32;
}

extern "C" fn leave() {
    // SAFETY: ends this process only.
    unsafe { TerminateProcess(GetCurrentProcess(), 0) };
}

/// Windows often crashes while unloading its part for PDF pages. The app ends itself at once for this reason, and so do
/// these tests if all of them have passed. After a failure the test program ends in another way, which does not get here.
pub fn leave_at_once() {
    static SET: Once = Once::new();
    SET.call_once(|| {
        // SAFETY: the function stays valid until the end and does not need anything else.
        unsafe { atexit(leave) };
    });
}
