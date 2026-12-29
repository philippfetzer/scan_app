//! Maintenance box via SNMP. Unencrypted and easy to forge: for display only, never triggers an action.
use crate::{Error, Result};
use std::net::{Ipv4Addr, UdpSocket};
use std::time::Duration;

/// SNMPv1 GET for 1.3.6.1.4.1.1248.1.2.2.1.1.1.4.1 (Epson status "ST2"), community `public`
const QUERY: [u8; 47] = *b"\x30\x2d\x02\x01\x00\x04\x06public\xa0\x20\x02\x01\x01\x02\x01\x00\x02\x01\x00\x30\x15\x30\x13\x06\x0f\x2b\x06\x01\x04\x01\x89\x60\x01\x02\x02\x01\x01\x01\x04\x01\x05\x00";

/// The meaning of the values comes from an unofficial source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MaintenanceBox {
    Good,
    NearlyFull,
    Full,
    Unknown,
}

pub fn maintenance_box(ip: Ipv4Addr) -> Result<MaintenanceBox> {
    let net = |_| Error::Unreachable;
    let s = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).map_err(net)?;
    // `connect` makes sure that only replies from the printer arrive
    s.connect((ip, 161)).map_err(net)?;
    s.set_read_timeout(Some(Duration::from_millis(1500))).map_err(net)?;
    let mut p = [0u8; 2048];
    for _ in 0..2 {
        s.send(&QUERY).map_err(net)?;
        if let Ok(n) = s.recv(&mut p) {
            return Ok(interpret(p.get(..n).unwrap_or_default()));
        }
    }
    Err(Error::Unreachable)
}

pub fn interpret(reply: &[u8]) -> MaintenanceBox {
    st2(reply)
        .and_then(|d| field(d, 0x37))
        .map_or(MaintenanceBox::Unknown, |w| {
            match w.get(1..).and_then(|w| w.iter().max()) {
                Some(0) => MaintenanceBox::Good,
                Some(1) => MaintenanceBox::NearlyFull,
                Some(2) => MaintenanceBox::Full,
                _ => MaintenanceBox::Unknown,
            }
        })
}

/// Payload of the status block after marker and length.
fn st2(b: &[u8]) -> Option<&[u8]> {
    let k = b"@BDC ST2\r\n";
    let i = b.windows(k.len()).position(|w| w == k)?;
    let (length, rest) = b.get(i + k.len()..)?.split_first_chunk::<2>()?;
    rest.get(..usize::from(u16::from_le_bytes(*length)))
}

/// Sequence of type, length, value.
fn field(mut d: &[u8], tag: u8) -> Option<&[u8]> {
    while let Some((&[a, n], rest)) = d.split_first_chunk::<2>() {
        let (value, after) = rest.split_at_checked(n.into())?;
        if a == tag {
            return Some(value);
        }
        d = after;
    }
    None
}
