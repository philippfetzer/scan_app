//! Finds printers via mDNS. Replies can be forged and only count as suggestions for [`crate::pairing`].
use crate::{CancelToken, Error, Result, net::Deadline};
use socket2::{Domain, Protocol, Socket, Type};
use std::{
    collections::BTreeMap,
    io,
    net::{Ipv4Addr, SocketAddr, UdpSocket},
    time::{Duration, Instant},
};
use windows_sys::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_SUCCESS};
use windows_sys::Win32::NetworkManagement::{
    IpHelper::{
        GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses, IF_TYPE_PPP,
        IF_TYPE_PROP_VIRTUAL, IF_TYPE_SOFTWARE_LOOPBACK, IF_TYPE_TUNNEL, IP_ADAPTER_ADDRESSES_LH,
    },
    Ndis::IfOperStatusUp,
};
use windows_sys::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};

const MDNS: (Ipv4Addr, u16) = (Ipv4Addr::new(224, 0, 0, 251), 5353);
/// More than a home network has addresses, so forged senders cannot push out the printer. A list of this length is
/// full, and the printer may be missing.
pub const MAX_FOUND: usize = 256;
/// A name in a real reply needs one or two pointers
const MAX_POINTERS: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    pub ip: Ipv4Addr,
    pub uuid: String,
    pub model: String,
}

/// Asks for encrypted eSCL scanners on all active adapters and returns the ET-2950 among them.
pub fn discover(duration: Duration, cancel: &CancelToken) -> Result<Vec<Suggestion>> {
    search(None, duration, cancel)
}

/// Returns only addresses that claim to be the printer with this identifier. No other device can crowd it out.
pub fn find(uuid: &str, duration: Duration, cancel: &CancelToken) -> Result<Vec<Suggestion>> {
    search(Some(uuid), duration, cancel)
}

fn search(wanted: Option<&str>, duration: Duration, cancel: &CancelToken) -> Result<Vec<Suggestion>> {
    let networks = own_networks().map_err(|e| Error::System(e.to_string()))?;
    let sockets: Vec<UdpSocket> = networks.iter().filter_map(|n| open(n.ip).ok()).collect();
    if sockets.is_empty() {
        return Err(Error::Unreachable);
    }
    collect(&sockets, &networks, MDNS.into(), wanted, duration, cancel)
}

fn collect(
    sockets: &[UdpSocket],
    networks: &[Network],
    target: SocketAddr,
    wanted: Option<&str>,
    duration: Duration,
    cancel: &CancelToken,
) -> Result<Vec<Suggestion>> {
    let mut query = b"\0\0\0\0\0\x01\0\0\0\0\0\0".to_vec();
    query.extend(b"\x07_uscans\x04_tcp\x05local\0\0\x0c\x80\x01");
    // Later than the end of the loop, so that only cancelling ends the search with an error
    let deadline = Deadline::new(duration + Duration::from_secs(1), cancel);
    let start = Instant::now();
    // One entry per address, so a single device cannot fill the list with invented identifiers
    let (mut sent, mut out) = (0, BTreeMap::new());
    let mut p = [0u8; 9000];
    while start.elapsed() < duration {
        // Ask twice, UDP packets get lost
        if start.elapsed() >= Duration::from_secs(1) * sent && sent < 2 {
            sockets.iter().for_each(|s| drop(s.send_to(&query, target)));
            sent += 1;
        }
        let mut quiet = true;
        for s in sockets {
            // A flood on one adapter must neither delay the end nor hide the other adapters
            for _ in 0..64 {
                let Ok((n, SocketAddr::V4(from))) = s.recv_from(&mut p) else {
                    break;
                };
                quiet = false;
                if let Some(v) = parse_reply(p.get(..n).unwrap_or_default(), *from.ip())
                    // mDNS stays in the own network, so any other sender is forged
                    .filter(|v| networks.iter().any(|n| n.contains(v.ip)))
                    .filter(|v| wanted.is_none_or(|w| v.uuid == w) && out.len() < MAX_FOUND)
                {
                    out.insert(v.ip, v);
                }
            }
        }
        if quiet {
            deadline.sleep(Duration::from_millis(50))?;
        } else {
            deadline.check()?;
        }
    }
    Ok(out.into_values().collect())
}

fn open(ip: Ipv4Addr) -> io::Result<UdpSocket> {
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    s.bind(&SocketAddr::from((ip, 0)).into())?;
    s.set_multicast_if_v4(&ip)?;
    s.set_multicast_ttl_v4(255)?;
    s.set_nonblocking(true)?;
    Ok(s.into())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Network {
    pub ip: Ipv4Addr,
    /// Length of the network prefix in bits
    pub prefix: u8,
}

impl Network {
    pub fn contains(&self, ip: Ipv4Addr) -> bool {
        let mask = u32::MAX.checked_shl(32 - u32::from(self.prefix.min(32))).unwrap_or(0);
        ip != self.ip && ip.to_bits() & mask == self.ip.to_bits() & mask
    }
}

/// Dial-up, virtual networks such as WireGuard, and tunnels are not part of the home network.
const NOT_HOME_NETWORK: [u32; 4] = [
    IF_TYPE_SOFTWARE_LOOPBACK,
    IF_TYPE_PPP,
    IF_TYPE_PROP_VIRTUAL,
    IF_TYPE_TUNNEL,
];

/// The networks of all connected adapters, without VPNs and the local machine itself.
pub fn own_networks() -> io::Result<Vec<Network>> {
    let mut size = 16 * 1024u32;
    for _ in 0..4 {
        // u64 instead of u8 so that the alignment fits the struct
        let mut buffer = vec![0u64; size.div_ceil(8) as usize];
        let head: *mut IP_ADAPTER_ADDRESSES_LH = buffer.as_mut_ptr().cast();
        // SAFETY: `buffer` is at least `size` bytes long and suitably aligned.
        let r = unsafe {
            GetAdaptersAddresses(
                u32::from(AF_INET),
                GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER,
                std::ptr::null(),
                head,
                &mut size,
            )
        };
        match r {
            ERROR_SUCCESS => {}
            ERROR_BUFFER_OVERFLOW => continue,
            232 => return Ok(Vec::new()), // no adapter present
            e => return Err(io::Error::from_raw_os_error(e as i32)),
        }
        let mut out = Vec::new();
        let mut a = head.cast_const();
        // SAFETY: Windows wrote a null-terminated list into `buffer`, which lives until the end of this loop.
        // Because of AF_INET every address is a SOCKADDR_IN.
        unsafe {
            while let Some(adapter) = a.as_ref() {
                let mut u = adapter.FirstUnicastAddress.cast_const();
                while let Some(address) = u.as_ref() {
                    if let Some(s) = address
                        .Address
                        .lpSockaddr
                        .cast::<SOCKADDR_IN>()
                        .as_ref()
                        .filter(|s| s.sin_family == AF_INET)
                    {
                        let ip = Ipv4Addr::from(u32::from_be(s.sin_addr.S_un.S_addr));
                        if adapter.OperStatus == IfOperStatusUp
                            && !NOT_HOME_NETWORK.contains(&adapter.IfType)
                            && !ip.is_loopback()
                        {
                            out.push(Network {
                                ip,
                                prefix: address.OnLinkPrefixLength,
                            });
                        }
                    }
                    u = address.Next;
                }
                a = adapter.Next;
            }
        }
        return Ok(out);
    }
    Err(io::Error::other("adapter list keeps changing"))
}

/// Reads an mDNS reply. The A record counts as the address and must match the sender.
pub fn parse_reply(b: &[u8], from: Ipv4Addr) -> Option<Suggestion> {
    let z = |i: usize| b.get(i..i + 2).and_then(|x| x.try_into().ok()).map(u16::from_be_bytes);
    if z(2)? & 0x8000 == 0 {
        return None;
    }
    let mut i = 12;
    for _ in 0..z(4)?.min(16) {
        i = name(b, i)?.1 + 4;
    }
    let records = u32::from(z(6)?) + u32::from(z(8)?) + u32::from(z(10)?);
    let (mut a, mut service, mut uuid, mut model) = (false, false, None, None);
    for _ in 0..records.min(64) {
        let (owner, j) = name(b, i)?;
        let (tag, n) = (z(j)?, usize::from(z(j + 8)?));
        let value = b.get(j + 10..j + 10 + n)?;
        match tag {
            1 => a |= value == from.octets(),
            12 => service |= owner.eq_ignore_ascii_case("_uscans._tcp.local"),
            16 => {
                let mut w = value;
                while let Some((&l, rest)) = w.split_first() {
                    let (t, after) = rest.split_at_checked(l.into())?;
                    w = after;
                    let t = String::from_utf8_lossy(t);
                    match t.split_once('=') {
                        Some((k, v)) if k.eq_ignore_ascii_case("uuid") => uuid = Some(v.to_ascii_lowercase()),
                        Some((k, v)) if k.eq_ignore_ascii_case("ty") => model = Some(v.to_owned()),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        i = j + 10 + n;
    }
    let (uuid, model) = (uuid?, model?);
    let clean = uuid.len() == 36 && uuid.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-');
    (a && service && clean && model.contains("ET-2950") && !model.chars().any(char::is_control)).then_some(Suggestion {
        ip: from,
        uuid,
        model,
    })
}

/// Name starting at `i` and the position after it. Pointers only lead backwards, so the search always ends.
fn name(b: &[u8], mut i: usize) -> Option<(String, usize)> {
    let (mut out, mut after, mut limit, mut pointers) = (String::new(), None, i, 0);
    loop {
        let n = usize::from(*b.get(i)?);
        match n >> 6 {
            0 if n == 0 => return Some((out, after.unwrap_or(i + 1))),
            0 => {
                if !out.is_empty() {
                    out.push('.');
                }
                out.push_str(&String::from_utf8_lossy(b.get(i + 1..i + 1 + n)?));
                if out.len() > 1024 {
                    return None;
                }
                i += 1 + n;
            }
            3 => {
                let target = (n & 0x3f) << 8 | usize::from(*b.get(i + 1)?);
                after.get_or_insert(i + 2);
                pointers += 1;
                if target >= limit || pointers > MAX_POINTERS {
                    return None;
                }
                (i, limit) = (target, target);
            }
            _ => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    const CAPTURE: &[u8] = include_bytes!("../tests/data/mdns.bin");
    const UUID: &str = "00000000-1111-2222-3333-444444444444";

    /// The real reply with another address and identifier
    fn reply(ip: Ipv4Addr, uuid: &str) -> Vec<u8> {
        let mut b = CAPTURE.to_vec();
        for (old, new) in [
            (&[192, 168, 0, 50][..], &ip.octets()[..]),
            (UUID.as_bytes(), uuid.as_bytes()),
        ] {
            let i = b.windows(old.len()).position(|w| w == old).unwrap();
            b[i..i + old.len()].copy_from_slice(new);
        }
        b
    }

    const HOME: Network = Network {
        ip: Ipv4Addr::LOCALHOST,
        prefix: 16,
    };

    fn socket(ip: Ipv4Addr) -> UdpSocket {
        let s = UdpSocket::bind((ip, 0)).unwrap();
        s.set_nonblocking(true).unwrap();
        s
    }

    fn search(before: &[(Ipv4Addr, Vec<u8>)], wanted: Option<&str>) -> Vec<Suggestion> {
        let s = socket(Ipv4Addr::LOCALHOST);
        let target = s.local_addr().unwrap();
        for (from, b) in before {
            UdpSocket::bind((*from, 0)).unwrap().send_to(b, target).unwrap();
        }
        // Asks itself, that packet is ignored
        collect(
            &[s],
            &[HOME],
            target,
            wanted,
            Duration::from_millis(300),
            &CancelToken::new(),
        )
        .unwrap()
    }

    #[test]
    fn nobody_can_crowd_out_the_printer() {
        let (liar, printer) = (Ipv4Addr::new(127, 0, 0, 2), Ipv4Addr::new(127, 0, 0, 3));
        let mut packets: Vec<_> = (0..40)
            .map(|i| (liar, reply(liar, &format!("{i:08}-1111-2222-3333-444444444444"))))
            .collect();
        packets.push((printer, reply(printer, UUID)));
        assert!(search(&packets, None).iter().any(|v| v.ip == printer));
        // Many forged addresses with other identifiers, also from outside
        let mut packets: Vec<_> = (1..=60)
            .map(|i| Ipv4Addr::new(127, u8::from(i > 40), 1, i))
            .map(|ip| (ip, reply(ip, "99999999-1111-2222-3333-444444444444")))
            .collect();
        packets.push((printer, reply(printer, UUID)));
        let all = search(&packets, None);
        assert!(all.len() == 41 && all.iter().any(|v| v.ip == printer));
        assert_eq!(
            search(&packets, Some(UUID)).iter().map(|v| v.ip).collect::<Vec<_>>(),
            [printer]
        );
    }

    #[test]
    fn a_flood_ends_with_the_search() {
        let s = socket(Ipv4Addr::LOCALHOST);
        let target = s.local_addr().unwrap();
        let done = AtomicBool::new(false);
        // Long chains of pointers used to take longer to read than to send
        let mut b = b"\0\0\x84\0\0\0\0\x40\0\0\0\0\0\0\x63\0\x01\0\0\0\0\x1f\x40\0\0".to_vec();
        while b.len() < 23 + 8000 {
            let [x, y] = ((b.len() as u16 - 2) | 0xc000).to_be_bytes();
            b.extend([x, y]);
        }
        let [x, y] = ((b.len() as u16 - 2) | 0xc000).to_be_bytes();
        (0..63).for_each(|_| b.extend([x, y, 0, 99, 0, 1, 0, 0, 0, 0, 0, 0]));
        let elapsed = std::thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    let from = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
                    // Ends by itself, so that the test fails instead of hanging
                    let start = Instant::now();
                    while !done.load(Ordering::SeqCst) && start.elapsed() < Duration::from_secs(5) {
                        let _ = from.send_to(&b, target);
                    }
                });
            }
            let start = Instant::now();
            collect(
                &[s],
                &[HOME],
                target,
                None,
                Duration::from_millis(300),
                &CancelToken::new(),
            )
            .unwrap();
            done.store(true, Ordering::SeqCst);
            start.elapsed()
        });
        assert!(elapsed < Duration::from_secs(2), "{elapsed:?}");
    }
}
