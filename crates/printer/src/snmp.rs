//! Maintenance box via SNMP. Unencrypted and easy to forge: for display only, never triggers an action.
use crate::{Error, Result};
use std::hash::{BuildHasher, RandomState};
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

/// SNMPv1 GET for 1.3.6.1.4.1.1248.1.2.2.1.1.1.4.1 (Epson status "ST2"), community `public`
fn query([a, b, c, d]: [u8; 4]) -> Vec<u8> {
    let mut q = b"\x30\x30\x02\x01\x00\x04\x06public\xa0\x23\x02\x04".to_vec();
    q.extend([a, b, c, d]);
    q.extend(b"\x02\x01\x00\x02\x01\x00\x30\x15\x30\x13\x06\x0f\x2b\x06\x01\x04\x01\x89\x60\x01\x02\x02\x01\x01\x01\x04\x01\x05\x00");
    q
}

/// The meaning of the values comes from an unofficial source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MaintenanceBox {
    Good,
    NearlyFull,
    Full,
    Unknown,
}

pub fn maintenance_box(ip: Ipv4Addr) -> Result<MaintenanceBox> {
    ask((ip, 161).into(), Duration::from_millis(1500))
}

fn ask(printer: SocketAddr, patience: Duration) -> Result<MaintenanceBox> {
    let net = |_| Error::Unreachable;
    let s = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).map_err(net)?;
    // `connect` makes sure that only replies from the printer arrive
    s.connect(printer).map_err(net)?;
    // A number that others cannot guess, so that they cannot answer in the printer's name without seeing the question.
    // Positive and never starting with a zero byte, which fixes its length.
    let [a, b, c, d, ..] = RandomState::new().hash_one(0).to_be_bytes();
    let id = [a & 0x3f | 0x40, b, c, d];
    let mut p = [0u8; 2048];
    for _ in 0..2 {
        s.send(&query(id)).map_err(net)?;
        let end = Instant::now() + patience;
        loop {
            let rest = end.saturating_duration_since(Instant::now());
            if rest.is_zero() {
                break;
            }
            s.set_read_timeout(Some(rest)).map_err(net)?;
            let Ok(n) = s.recv(&mut p) else { break };
            let reply = p.get(..n).unwrap_or_default();
            if number(reply) == Some(&id) {
                return Ok(interpret(reply));
            }
        }
    }
    Err(Error::Unreachable)
}

/// The number of the question that a reply belongs to.
pub fn number(reply: &[u8]) -> Option<&[u8]> {
    /// Content of the next element if it has this tag, and what follows
    fn element(b: &[u8], tag: u8) -> Option<(&[u8], &[u8])> {
        let (&[t, n], rest) = b.split_first_chunk::<2>()?;
        let (n, rest) = match n {
            0..=0x7f => (usize::from(n), rest),
            0x81 => rest.split_first().map(|(n, rest)| (usize::from(*n), rest))?,
            0x82 => rest
                .split_first_chunk::<2>()
                .map(|(n, rest)| (usize::from(u16::from_be_bytes(*n)), rest))?,
            _ => return None,
        };
        rest.split_at_checked(n).filter(|_| t == tag)
    }
    let (message, _) = element(reply, 0x30)?;
    let (_version, rest) = element(message, 2)?;
    let (_community, rest) = element(rest, 4)?;
    let (response, _) = element(rest, 0xa2)?;
    element(response, 2).map(|e| e.0)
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The recorded reply with another number
    fn reply(id: &[u8]) -> Vec<u8> {
        let capture = include_bytes!("../tests/data/snmp.bin");
        assert_eq!(number(capture), Some(&[1][..]));
        // Three more bytes in the message and in the response
        let mut b = capture[..14].to_vec();
        b[2] += 3;
        b.extend([0xa2, 0x81, capture[16] + 3, 2, 4]);
        b.extend(id);
        b.extend(&capture[20..]);
        b
    }

    #[test]
    fn only_the_answer_to_our_question_counts() {
        let printer = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        printer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let address = printer.local_addr().unwrap();
        let answer = |honest: bool| {
            let mut p = [0; 100];
            let (n, from) = printer.recv_from(&mut p).unwrap();
            assert_eq!(n, 50);
            let id: [u8; 4] = p[17..21].try_into().unwrap();
            let mut full = reply(&[0x41, 0, 0, 0]);
            let i = full.windows(4).position(|w| w == [0x37, 3, 2, 0]).unwrap();
            full[i + 3] = 2;
            printer.send_to(&full, from).unwrap();
            printer.send_to(b"garbage", from).unwrap();
            if honest {
                printer.send_to(&reply(&id), from).unwrap();
            }
            id
        };
        std::thread::scope(|s| {
            let asked = s.spawn(|| ask(address, Duration::from_millis(300)));
            let first = answer(true);
            assert_eq!(asked.join().unwrap(), Ok(MaintenanceBox::Good));
            let asked = s.spawn(|| ask(address, Duration::from_millis(50)));
            assert_ne!(first, answer(false));
            answer(false);
            assert_eq!(asked.join().unwrap(), Err(Error::Unreachable));
        });
        let r = reply(&[0x41, 2, 3, 4]);
        assert!((0..r.len()).all(|n| number(&r[..n]).is_none()));
    }
}
