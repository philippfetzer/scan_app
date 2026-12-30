//! "Scan to Computer": answers the printer's search (UDP) and accepts the button press (TCP).
//! A button press is only a hint. Scans always come from the paired printer, after its certificate was checked.
use crate::{
    Error, Printer, Result, discovery,
    net::{self, Connection, Deadline},
    xml,
};
use socket2::{Domain, Protocol, Socket, Type};
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::os::windows::io::AsRawSocket;
use std::sync::{
    Arc, Mutex, MutexGuard, PoisonError,
    atomic::{AtomicBool, Ordering},
    mpsc::SyncSender,
};
use std::thread::{Builder, JoinHandle};
use std::time::{Duration, Instant};
use windows_sys::Win32::Networking::WinSock::{SO_EXCLUSIVEADDRUSE, SOL_SOCKET, setsockopt};

pub const PORT: u16 = 2968;
const MULTICAST_GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 255, 253);
const MAX_CONNECTIONS: usize = 4;
/// Including those that are being closed
const MAX_THREADS: usize = 8;
const MAX_REQUEST: usize = 64 * 1024;
const MIN_GAP: Duration = Duration::from_secs(10);
/// The budget for scans: so many in a row, then one more per [`REFILL`]. Somebody who never stops needs about 35 seconds
/// for a page and could go on for 40 minutes. A used up budget blocks the button for a minute at most, no matter who
/// used it up.
const BUDGET: u32 = 30;
const REFILL: Duration = Duration::from_secs(60);
/// Pause between two notices about discarded presses
const QUIET: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Jpeg,
    Pdf,
    Preview,
}

#[derive(Debug)]
pub enum PushEvent {
    /// Keep the permit until the scan has ended. While it lives, no further button press is accepted.
    Pressed(Target, Permit),
    /// Too fast, too often or while a scan is running. Comes at most every 30 seconds.
    Discarded(Target),
    /// The service stopped working, for example because the network adapter is gone.
    Stopped,
}

/// At most one scan at a time, with a minimum gap and a budget.
/// Owned by the app and valid across restarts of the service, otherwise a restart would allow two scans at once.
#[derive(Clone, Debug, Default)]
pub struct Throttle(Arc<Mutex<Counters>>);

#[derive(Debug, Default)]
struct Counters {
    running: bool,
    last: Option<Instant>,
    /// When the whole budget is available again
    full: Option<Instant>,
    /// Last notice about a discarded press
    told: Option<Instant>,
}

impl Throttle {
    pub fn try_start(&self, now: Instant) -> Option<Permit> {
        let mut z = self.lock();
        let used = z.full.map_or(Duration::ZERO, |t| t.saturating_duration_since(now));
        if z.running || used > REFILL * (BUDGET - 1) || z.last.is_some_and(|t| now.duration_since(t) < MIN_GAP) {
            return None;
        }
        z.running = true;
        z.last = Some(now);
        z.full = Some(now + used + REFILL);
        Some(Permit(self.clone()))
    }

    /// Whether to tell the user about a discarded press. Somebody who floods the button must not flood the screen.
    pub fn may_tell(&self, now: Instant) -> bool {
        let mut z = self.lock();
        let quiet = z.told.is_some_and(|t| now.duration_since(t) < QUIET);
        if !quiet {
            z.told = Some(now);
        }
        !quiet
    }

    fn lock(&self) -> MutexGuard<'_, Counters> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Debug)]
pub struct Permit(Throttle);

impl Drop for Permit {
    fn drop(&mut self) {
        self.0.lock().running = false;
    }
}

/// Runs until it is dropped. Listens only on the adapter in the printer's own network, never on one that Windows
/// reports as a VPN.
///
/// The app starts it only after the printer has proven itself at this address with its certificate.
/// Otherwise it might listen in a foreign network that uses the same addresses.
/// The app restarts it after a network change, wake-up, new printer address or [`PushEvent::Stopped`].
#[derive(Debug)]
pub struct PushService {
    bound: Ipv4Addr,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    waker: UdpSocket,
}

impl PushService {
    pub fn healthy_at(&self, local: Ipv4Addr) -> bool {
        self.bound == local
            && self.thread.as_ref().is_some_and(|t| !t.is_finished())
            && !self.stop.load(Ordering::SeqCst)
    }

    pub fn start(printer: &Printer, name: &str, throttle: &Throttle, events: SyncSender<PushEvent>) -> Result<Self> {
        Self::start_on(
            (own_address(printer.ip)?, PORT).into(),
            printer.ip,
            name,
            throttle,
            events,
        )
    }

    pub fn start_on(
        address: SocketAddr,
        printer_ip: Ipv4Addr,
        name: &str,
        throttle: &Throttle,
        events: SyncSender<PushEvent>,
    ) -> Result<Self> {
        let SocketAddr::V4(v4) = address else {
            return Err(Error::Unreachable);
        };
        let open = |tag, protocol| -> std::io::Result<Socket> {
            let s = Socket::new(Domain::IPV4, tag, Some(protocol))?;
            // No other program may share the port and intercept button presses
            let on = 1i32;
            // SAFETY: the socket is open, pointer and length describe an i32 on the stack.
            if unsafe {
                setsockopt(
                    s.as_raw_socket() as usize,
                    SOL_SOCKET,
                    SO_EXCLUSIVEADDRUSE,
                    (&raw const on).cast(),
                    4,
                )
            } != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            s.bind(&address.into())?;
            s.set_nonblocking(true)?;
            Ok(s)
        };
        let classify = |e: std::io::Error| match e.kind() {
            ErrorKind::AddrInUse | ErrorKind::PermissionDenied => Error::PortInUse,
            ErrorKind::AddrNotAvailable => Error::Unreachable,
            _ => Error::System(e.to_string()),
        };
        let tcp = open(Type::STREAM, Protocol::TCP).map_err(classify)?;
        tcp.listen(8).map_err(classify)?;
        let udp = open(Type::DGRAM, Protocol::UDP).map_err(classify)?;
        udp.join_multicast_v4(&MULTICAST_GROUP, v4.ip()).map_err(classify)?;
        // Connected to itself, so it accepts only its own packets. It keeps working even when the adapter is gone.
        let waker = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).map_err(classify)?;
        waker.connect(waker.local_addr().map_err(classify)?).map_err(classify)?;
        waker.set_nonblocking(true).map_err(classify)?;
        let stop = Arc::new(AtomicBool::new(false));
        let l = Listener {
            udp: udp.into(),
            tcp: tcp.into(),
            printer_ip,
            own_ip: *v4.ip(),
            name: clean_name(name),
            events,
            waker: waker.try_clone().map_err(classify)?,
            throttle: throttle.clone(),
            open: Arc::default(),
            stop: stop.clone(),
        };
        let thread = Builder::new()
            .name("push-scan".into())
            .stack_size(128 * 1024)
            .spawn(move || l.run())
            .map_err(|e| Error::System(e.to_string()))?;
        Ok(Self {
            bound: *v4.ip(),
            stop,
            thread: Some(thread),
            waker,
        })
    }
}

impl Drop for PushService {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // If waking fails, the thread notices the stop flag after 30 seconds at the latest
        let _ = self.waker.send(b"stop");
        if let Some(f) = self.thread.take() {
            let _ = f.join();
        }
    }
}

struct Listener {
    udp: UdpSocket,
    tcp: TcpListener,
    waker: UdpSocket,
    printer_ip: Ipv4Addr,
    own_ip: Ipv4Addr,
    name: String,
    events: SyncSender<PushEvent>,
    throttle: Throttle,
    open: Open,
    stop: Arc<AtomicBool>,
}

impl Listener {
    fn run(self) {
        let mut error = 0;
        while !self.stop.load(Ordering::SeqCst) {
            let ok = match net::ready(
                [
                    self.udp.as_raw_socket(),
                    self.tcp.as_raw_socket(),
                    self.waker.as_raw_socket(),
                ],
                false,
                Duration::from_secs(30),
            ) {
                // Nothing happened: a vanished adapter does not report itself, so check that our own address still exists
                Ok([false, false, false]) => UdpSocket::bind((self.own_ip, 0)).is_ok(),
                Ok([udp, tcp, woken]) => {
                    if woken {
                        let _ = self.waker.recv(&mut [0; 16]);
                    }
                    (!udp || self.on_search()) && (!tcp || self.on_connection())
                }
                Err(_) => false,
            };
            error = if ok { 0 } else { error + 1 };
            if error > 0 {
                std::thread::sleep(Duration::from_millis(200));
            }
            if error > 25 || error > 0 && UdpSocket::bind((self.own_ip, 0)).is_err() {
                self.stop.store(true, Ordering::SeqCst);
                let _ = self.events.try_send(PushEvent::Stopped);
                return;
            }
        }
    }

    fn on_search(&self) -> bool {
        let mut p = [0u8; 1500];
        match self.udp.recv_from(&mut p) {
            Ok((n, from)) => {
                if from.ip() == self.printer_ip
                    && let Some(a) = p.get(..n).and_then(|b| answer_search(b, &self.name, self.own_ip))
                {
                    let _ = self.udp.send_to(&a, (self.printer_ip, PORT));
                    if from.port() != PORT {
                        let _ = self.udp.send_to(&a, from);
                    }
                }
                true
            }
            // "Port unreachable" echoing one of our replies and oversized packets are harmless
            Err(e) => {
                matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::ConnectionReset)
                    || e.raw_os_error() == Some(10040)
            }
        }
    }

    fn on_connection(&self) -> bool {
        let (c, from) = match self.tcp.accept() {
            Ok(x) => x,
            Err(e) => return matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::ConnectionReset),
        };
        if from.ip() != self.printer_ip {
            return true;
        }
        let Some(slot) = Slot::new(&self.open, &c, from.port()) else {
            return true;
        };
        let (events, throttle, stop) = (self.events.clone(), self.throttle.clone(), self.stop.clone());
        let _ = Builder::new().stack_size(256 * 1024).spawn(move || {
            let _slot = slot;
            let Ok(Some(target)) = accept_push(c) else { return };
            if stop.load(Ordering::SeqCst) {
                return;
            }
            let now = Instant::now();
            let e = match throttle.try_start(now) {
                Some(permit) => PushEvent::Pressed(target, permit),
                None if throttle.may_tell(now) => PushEvent::Discarded(target),
                None => return,
            };
            // If the app accepts nothing more, the permit is dropped here and the button stays usable
            let _ = events.try_send(e);
        });
        true
    }
}

/// The connections in use, oldest first, each with the port of the other side
type Open = Arc<Mutex<Vec<(u16, TcpStream)>>>;

/// Frees the slot even if the thread does not start or panics.
struct Slot(Open, u16);

impl Slot {
    /// Silent connections must not keep the button from working, so the oldest ones make room.
    fn new(open: &Open, c: &TcpStream, port: u16) -> Option<Self> {
        let copy = c.try_clone().ok()?;
        let mut all = open.lock().unwrap_or_else(PoisonError::into_inner);
        if all.len() >= MAX_THREADS {
            return None;
        }
        for (_, old) in all.iter().take((all.len() + 1).saturating_sub(MAX_CONNECTIONS)) {
            let _ = old.shutdown(Shutdown::Both);
        }
        all.push((port, copy));
        Some(Self(open.clone(), port))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(i) = all.iter().position(|(port, _)| *port == self.1) {
            all.remove(i);
        }
    }
}

/// Our own address in the printer's network. A printer that is only reachable through a router or VPN does not count.
pub fn own_address(printer_ip: Ipv4Addr) -> Result<Ipv4Addr> {
    let networks = discovery::own_networks().map_err(|e| Error::System(e.to_string()))?;
    let on_link: Vec<_> = networks
        .iter()
        .filter(|n| n.contains(printer_ip))
        .map(|n| n.ip)
        .collect();
    // Cable and Wi-Fi in the same network: use the route Windows takes
    let route = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
        .and_then(|s| s.connect((printer_ip, 443)).and_then(|()| s.local_addr()));
    on_link
        .iter()
        .find(|ip| route.as_ref().is_ok_and(|w| w.ip() == **ip))
        .or(on_link.first())
        .copied()
        .ok_or(Error::Unreachable)
}

/// Name shown on the printer: at most 15 Latin characters and nothing that upsets the protocol.
pub fn clean_name(name: &str) -> String {
    let n: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ' ' | '.'))
        .take(15)
        .collect();
    let n = n.trim();
    if n.is_empty() { "PC".into() } else { n.into() }
}

/// Reply to an SLPv2 request for `NetScanMonitor-agent`, otherwise `None`.
pub fn answer_search(b: &[u8], name: &str, ip: Ipv4Addr) -> Option<Vec<u8>> {
    fn text<'a>(b: &mut &'a [u8]) -> Option<&'a [u8]> {
        let (n, rest) = b.split_first_chunk::<2>()?;
        let (t, rest) = rest.split_at_checked(u16::from_be_bytes(*n).into())?;
        *b = rest;
        Some(t)
    }
    let (head, mut rest) = b.split_first_chunk::<12>()?;
    let [2, 6, .., x0, x1] = *head else { return None };
    let language = text(&mut rest).filter(|s| s.len() <= 16)?;
    text(&mut rest)?;
    if text(&mut rest)? != b"service:NetScanMonitor-agent" {
        return None;
    }
    let attr = format!("(ClientName={name}),(IPAddress={ip}),(EventPort={PORT})");
    let n = u16::try_from(14 + language.len() + 2 + 2 + attr.len() + 1).ok()?;
    let mut a = vec![2, 7, 0];
    a.extend(n.to_be_bytes());
    a.extend([0, 0, 0, 0, 0, x0, x1]);
    a.extend((language.len() as u16).to_be_bytes());
    a.extend(language);
    a.extend([0, 0]);
    a.extend((attr.len() as u16).to_be_bytes());
    a.extend(attr.as_bytes());
    a.push(0);
    Some(a)
}

/// A request from the printer, as far as it has arrived.
#[derive(Debug, PartialEq, Eq)]
pub enum PushRequest {
    Incomplete,
    /// Sequence number and target. Without a target the request is unknown.
    Complete(u32, Option<Target>),
}

/// The printer address inside the request is ignored on purpose.
pub fn parse_push(d: &[u8]) -> Result<PushRequest> {
    let Some(i) = d.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Ok(PushRequest::Incomplete);
    };
    let (head, rest) = d.split_at(i);
    let head = String::from_utf8_lossy(head);
    let field = |n: &str| {
        head.split("\r\n")
            .filter_map(|z| z.split_once(':'))
            .find(|(k, _)| k.trim().eq_ignore_ascii_case(n))
            .and_then(|(_, w)| w.trim().parse::<u32>().ok())
    };
    let length = field("content-length").unwrap_or(0) as usize;
    if length > MAX_REQUEST {
        return Err(Error::TooLarge);
    }
    let Some(body) = rest.get(4..4 + length) else {
        return Ok(PushRequest::Incomplete);
    };
    let target = if head.starts_with("POST /PushScan ") {
        xml::parse(body).ok().and_then(|x| match x.value("PushScanIDIn")? {
            "01" => Some(Target::Jpeg),
            "02" => Some(Target::Pdf),
            "04" => Some(Target::Preview),
            _ => None,
        })
    } else {
        None
    };
    Ok(PushRequest::Complete(field("x-uid").unwrap_or(1), target))
}

fn accept_push(c: TcpStream) -> Result<Option<Target>> {
    let mut c =
        Connection::from_stream(c, Deadline::fixed(Duration::from_secs(5))).map_err(|_| Error::ConnectionLost)?;
    let mut d = Vec::new();
    let mut p = [0u8; 4096];
    loop {
        match c.read(&mut p) {
            Ok(n) if n > 0 => d.extend_from_slice(p.get(..n).unwrap_or_default()),
            _ => return Err(c.deadline.classify(Error::ConnectionLost)),
        }
        if d.len() > MAX_REQUEST {
            return Err(Error::TooLarge);
        }
        let PushRequest::Complete(uid, target) = parse_push(&d)? else {
            continue;
        };
        let xml = format!(
            "<?xml version=\"1.0\" ?>\r\n<s:Envelope xmlns:s=\"http://www.w3.org/2003/05/soap-envelope\"><s:Body><p:PushScanResponse xmlns:p=\"http://schema.epson.net/EpsonNet/Scan/2004/pushscan\"><StatusOut>{}</StatusOut></p:PushScanResponse></s:Body></s:Envelope>\r\n",
            if target.is_some() { "OK" } else { "NG" }
        );
        let reply = format!(
            "HTTP/1.0 200 OK\r\nServer : Epson Net Scan Monitor/2.0\r\nContent-Type : application/octet-stream\r\nContent-Length : {}\r\nx-protocol-name : Epson Network Service Protocol\r\nx-protocol-version : 2.00\r\nx-uid : {uid}\r\nx-status : 0001\r\n\r\n{xml}",
            xml.len()
        );
        // The button press counts even if the printer does not collect the reply
        let _ = c.write_all(reply.as_bytes());
        return Ok(target);
    }
}
