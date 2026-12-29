//! Downloads through Windows, with its proxy settings and its certificate check. Follows redirects, but only to HTTPS.
use crate::Error;
use std::{
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
use windows_sys::Win32::Networking::WinHttp::*;

const DEADLINE: Duration = Duration::from_secs(900);

struct Handle(*mut core::ffi::c_void);

impl Handle {
    fn new(h: *mut core::ffi::c_void) -> Result<Self, Error> {
        if h.is_null() { Err(Error::Offline) } else { Ok(Self(h)) }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: closed exactly once.
        unsafe { WinHttpCloseHandle(self.0) };
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// Hands every received part to `take`, which returns `false` to stop. Fails if more than `most` bytes arrive.
pub fn get(url: &str, most: u64, take: &mut dyn FnMut(&[u8]) -> bool) -> Result<(), Error> {
    let (secure, rest) = match url.split_once("://") {
        Some(("https", r)) => (true, r),
        // Only the test server on this PC
        Some(("http", r)) if cfg!(debug_assertions) && r.starts_with("127.0.0.1:") => (false, r),
        _ => return Err(Error::Offline),
    };
    let (host, path) = rest.split_once('/').ok_or(Error::Offline)?;
    let (host, port) = match host.split_once(':') {
        Some((h, p)) => (h, p.parse().map_err(|_| Error::Offline)?),
        None => (host, 443),
    };
    let end = Instant::now() + DEADLINE;
    let (agent, host, path, verb) = (wide("Me.Scan"), wide(host), wide(&format!("/{path}")), wide("GET"));
    // SAFETY: all texts end with a zero, all buffers and handles outlive the calls that use them.
    unsafe {
        let session = Handle::new(WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            null(),
            null(),
            0,
        ))?;
        WinHttpSetTimeouts(session.0, 10_000, 10_000, 15_000, 15_000);
        let connection = Handle::new(WinHttpConnect(session.0, host.as_ptr(), port, 0))?;
        let request = Handle::new(WinHttpOpenRequest(
            connection.0,
            verb.as_ptr(),
            path.as_ptr(),
            null(),
            null(),
            null(),
            if secure { WINHTTP_FLAG_SECURE } else { 0 },
        ))?;
        if WinHttpSendRequest(request.0, null(), 0, null(), 0, 0, 0) == 0
            || WinHttpReceiveResponse(request.0, null_mut()) == 0
        {
            return Err(Error::Offline);
        }
        let (mut status, mut size) = (0u32, 4u32);
        let ok = WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            (&raw mut status).cast(),
            &raw mut size,
            null_mut(),
        );
        if ok == 0 || status != 200 {
            return Err(Error::Offline);
        }
        let (mut part, mut total) = (vec![0u8; 1 << 16], 0u64);
        loop {
            let mut n = 0;
            if Instant::now() > end
                || WinHttpReadData(request.0, part.as_mut_ptr().cast(), part.len() as u32, &raw mut n) == 0
            {
                return Err(Error::Offline);
            }
            let Some(d) = part.get(..n as usize).filter(|d| !d.is_empty()) else {
                return Ok(());
            };
            total += u64::from(n);
            if total > most {
                return Err(Error::Untrusted);
            }
            if !take(d) {
                return Err(Error::Storage);
            }
        }
    }
}
