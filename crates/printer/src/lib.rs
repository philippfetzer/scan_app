//! Connection to the Epson ET-2950: discovery, pairing, status, scanning, panel button and nozzle check.
//!
//! Ground rules of this crate:
//! - The certificate is checked against the stored fingerprint before the first byte is sent.
//! - Every reply has a size limit and a total deadline, every wait can be cancelled.
//! - An image is only handed over once it was fully decoded and matches the job.
//! - Nothing is ever printed a second time on its own.
#![cfg_attr(
    test,
    allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)
)]

pub mod discovery;
pub mod epson;
mod error;
pub mod escl;
pub mod http;
pub mod ipp;
pub mod jpeg;
mod net;
pub mod nozzle_check;
pub mod pairing;
pub mod printing;
pub mod push_scan;
pub mod snmp;
mod tls;
pub mod xml;

pub use error::{Error, Result};
pub use net::CancelToken;

use std::{fmt, net::Ipv4Addr};

/// SHA-256 of the printer's complete certificate.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Fingerprint(pub [u8; 32]);

impl Fingerprint {
    /// The beginning, short enough for people to compare: `3F2A 91BC 04DE 77A1`
    pub fn short(&self) -> String {
        let pairs: Vec<String> = self
            .0
            .as_chunks::<2>()
            .0
            .iter()
            .take(4)
            .map(|[a, b]| format!("{a:02X}{b:02X}"))
            .collect();
        pairs.join(" ")
    }
}

impl fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

impl fmt::Debug for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl std::str::FromStr for Fingerprint {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self> {
        let invalid = Error::Malformed("fingerprint");
        if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(invalid);
        }
        let mut out = [0u8; 32];
        for (z, p) in out.iter_mut().zip(s.as_bytes().as_chunks::<2>().0) {
            let p = std::str::from_utf8(p).map_err(|_| invalid.clone())?;
            *z = u8::from_str_radix(p, 16).map_err(|_| invalid.clone())?;
        }
        Ok(Self(out))
    }
}

/// Ports of the printer. Only the tests deviate from the default.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ports {
    pub https: u16,
    pub ipps: u16,
    pub epson: u16,
}

impl Default for Ports {
    fn default() -> Self {
        Self {
            https: 443,
            ipps: 631,
            epson: 1865,
        }
    }
}

/// The paired printer. The address may change, identifier and fingerprint may not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Printer {
    pub ip: Ipv4Addr,
    pub ports: Ports,
    pub fingerprint: Fingerprint,
    /// UUID that the printer reports via mDNS and eSCL. Only used to find it again, never as proof.
    pub uuid: String,
}
