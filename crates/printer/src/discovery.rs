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
/// No home has more devices of this kind. Protects against a flood of forged replies.
const MAX_SUGGESTIONS: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    pub ip: Ipv4Addr,
    pub uuid: String,
    pub model: String,
}

/// Asks for encrypted eSCL scanners on all active adapters and returns the ET-2950 among them.
pub fn discover(duration: Duration, cancel: &CancelToken) -> Result<Vec<Suggestion>> {
    let sockets: Vec<UdpSocket> = own_networks()
        .map_err(|e| Error::System(e.to_string()))?
        .into_iter()
        .filter_map(|n| open(n.ip).ok())
        .collect();
    if sockets.is_empty() {
        return Err(Error::Unreachable);
    }
    let mut query = b"\0\0\0\0\0\x01\0\0\0\0\0\0".to_vec();
    query.extend(b"\x07_uscans\x04_tcp\x05local\0\0\x0c\x80\x01");
    let deadline = Deadline::new(duration + Duration::from_secs(1), cancel);
    let start = Instant::now();
    let (mut sent, mut out) = (0, BTreeMap::new());
    let mut p = [0u8; 9000];
    while start.elapsed() < duration {
        // Ask twice, UDP packets get lost
        if start.elapsed() >= Duration::from_secs(1) * sent && sent < 2 {
            sockets.iter().for_each(|s| drop(s.send_to(&query, MDNS)));
            sent += 1;
        }
        for s in &sockets {
            while let Ok((n, SocketAddr::V4(from))) = s.recv_from(&mut p) {
                if let Some(v) =
                    parse_reply(p.get(..n).unwrap_or_default(), *from.ip()).filter(|_| out.len() < MAX_SUGGESTIONS)
                {
                    out.insert((v.ip, v.uuid.clone()), v);
                }
            }
        }
        deadline.sleep(Duration::from_millis(50))?;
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
    let (mut out, mut after, mut limit) = (String::new(), None, i);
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
                if target >= limit {
                    return None;
                }
                (i, limit) = (target, target);
            }
            _ => return None,
        }
    }
}
