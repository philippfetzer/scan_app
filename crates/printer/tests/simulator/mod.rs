//! Simulated ET-2950 based on real captures (`tests/data`, anonymised).
//! Delivers dropped connections, rejections, garbage and malicious replies on demand.
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use native_tls::{Identity, TlsAcceptor, TlsStream};
use printer::{
    CancelToken, Fingerprint, Ports, Printer,
    escl::{Area, Resolution, ScanContext, ScanSettings, Timeouts},
};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub const CAPABILITIES: &[u8] = include_bytes!("../data/capabilities.http");
pub const IDLE: &[u8] = include_bytes!("../data/status-idle.http");
pub const PROCESSING: &[u8] = include_bytes!("../data/status-processing.http");
pub const IPP: &[u8] = include_bytes!("../data/ipp-attributes.http");
pub const MDNS: &[u8] = include_bytes!("../data/mdns.bin");
pub const SNMP: &[u8] = include_bytes!("../data/snmp.bin");
pub const PRINTER_UUID: &str = "00000000-1111-2222-3333-444444444444";

pub fn body(http: &[u8]) -> &[u8] {
    &http[http.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4..]
}

/// Artificial page: gradient, noise and edges, so that every part of the image carries data.
pub fn page(b: usize, h: usize, colour: bool) -> Vec<u8> {
    page_with(b, h, colour, |_| ())
}

pub fn page_with(
    b: usize,
    h: usize,
    colour: bool,
    configure: impl Fn(&mut jpeg_encoder::Encoder<&mut Vec<u8>>),
) -> Vec<u8> {
    let mut z = 1u32;
    let mut p = Vec::new();
    for y in 0..h {
        for x in 0..b {
            z = z.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let w = (x * 180 / b + y * 30 / h) as u8 + (z >> 27) as u8;
            p.push(if x % 97 < 3 { 10 } else { w });
            if colour {
                p.extend([255 - w, w / 2]);
            }
        }
    }
    let mut out = Vec::new();
    let mut e = jpeg_encoder::Encoder::new(&mut out, 80);
    configure(&mut e);
    e.encode(
        &p,
        b as u16,
        h as u16,
        if colour {
            jpeg_encoder::ColorType::Rgb
        } else {
            jpeg_encoder::ColorType::Luma
        },
    )
    .unwrap();
    out
}

/// A4 at 100 dpi, the lowest resolution keeps the tests fast
pub const SETTINGS: ScanSettings = ScanSettings {
    resolution: Resolution::Dpi100,
    colour: true,
    area: Area::A4,
};
pub static IMAGE: LazyLock<Vec<u8>> = LazyLock::new(|| page(826, 1169, true));

#[derive(Clone)]
pub enum Acceptance {
    Normal,
    Busy(usize),
    /// Raw reply, no job is created
    Raw(Vec<u8>),
    /// The job is created but the connection ends before the reply
    Lost,
}

#[derive(Clone)]
pub enum Image {
    Good,
    Content(Vec<u8>),
    DropsAt(usize),
    HangsAt(usize),
    /// Raw reply including the head
    Raw(Vec<u8>),
    /// Valid start, then data without end
    Endless,
    /// One byte every 50 ms
    Trickles,
}

pub struct State {
    pub acceptance: Acceptance,
    pub image: Image,
    /// How many times closing fails
    pub close_failures: usize,
    /// Busy after a button press until the Epson session ends or the printer gives up by itself (real device: 31 seconds)
    pub epson_waiting: Option<Instant>,
    /// An Epson session was started but not finished. In that case the simulator never frees itself.
    pub epson_stuck: bool,
    pub image_duration: Duration,
    pub capabilities: Vec<u8>,
    pub ipp: Vec<u8>,
    pub job_reply: Option<Vec<u8>>,
    pub job_state: i32,
    pub print_reply_lost: bool,
    /// Every connection ends at once, as in a network drop
    pub away: bool,
    /// Reply to Create-Job instead of a new job. Empty: the job is created but the connection ends before the reply.
    pub create_reply: Option<Vec<u8>>,
    /// The printer takes no more data of a job after this many bytes, for example because it is still printing
    pub hold_at: Option<usize>,
    /// The connection breaks after this many bytes of a job
    pub drop_at: Option<usize>,
    /// Refuses this many requests to cancel before accepting one
    pub cancel_refusals: usize,
    /// How often the job still counts as running after it was cancelled
    pub cancel_delay: usize,
    // Observations
    /// Created with Create-Job, waits for its data
    pub job_open: bool,
    pub jobs_created: usize,
    pub job_cancelled: bool,
    pub sending: usize,
    pub open: Option<String>,
    pub created: usize,
    pub closed: Vec<String>,
    pub printed: Vec<Vec<u8>>,
    pub bytes: usize,
    pub requests: Vec<String>,
}

pub struct Simulator {
    pub printer: Printer,
    state: Arc<Mutex<State>>,
}

pub enum Certificate {
    Own,
    Foreign,
    /// Names an address for fetching its issuer, see [`FETCH_PORT`]
    Fetching,
}

pub const FETCH_PORT: u16 = 48_123;

impl Simulator {
    pub fn new() -> Self {
        Self::with(
            [127, 0, 0, 1].into(),
            [Certificate::Own, Certificate::Own, Certificate::Own],
        )
    }

    pub fn with(ip: Ipv4Addr, certificates: [Certificate; 3]) -> Self {
        let state = Arc::new(Mutex::new(State {
            acceptance: Acceptance::Normal,
            image: Image::Good,
            close_failures: 0,
            epson_waiting: None,
            epson_stuck: false,
            image_duration: Duration::from_millis(60),
            capabilities: CAPABILITIES.to_vec(),
            ipp: IPP.to_vec(),
            job_reply: None,
            job_state: 9,
            print_reply_lost: false,
            away: false,
            create_reply: None,
            hold_at: None,
            drop_at: None,
            cancel_refusals: 0,
            cancel_delay: 0,
            job_open: false,
            jobs_created: 0,
            job_cancelled: false,
            sending: 0,
            open: None,
            created: 0,
            closed: Vec::new(),
            printed: Vec::new(),
            bytes: 0,
            requests: Vec::new(),
        }));
        let mut ports = [0; 3];
        for (i, a) in certificates.into_iter().enumerate() {
            let l = TcpListener::bind((ip, 0)).unwrap();
            ports[i] = l.local_addr().unwrap().port();
            let (state, tls) = (state.clone(), Arc::new(TlsAcceptor::new(identity(&a)).unwrap()));
            std::thread::spawn(move || {
                for c in l.incoming().flatten() {
                    let (state, tls) = (state.clone(), tls.clone());
                    if state.lock().unwrap().away {
                        continue;
                    }
                    std::thread::spawn(move || {
                        c.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
                        if let Ok(s) = tls.accept(c) {
                            let _ = if i == 2 { epson(s, &state) } else { http(s, &state) };
                        }
                    });
                }
            });
        }
        let printer = Printer {
            ip,
            ports: Ports {
                https: ports[0],
                ipps: ports[1],
                epson: ports[2],
            },
            fingerprint: fingerprint_of(include_str!("../data/test-cert.pem")),
            uuid: PRINTER_UUID.into(),
        };
        Self { printer, state }
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// Acts as soon as this many bytes of a job have arrived. A fixed pause would be too short on a busy PC.
    pub fn when_sending(&self, bytes: usize, action: impl FnOnce() + Send + 'static) {
        let state = self.state.clone();
        std::thread::spawn(move || {
            while state.lock().unwrap().sending < bytes {
                std::thread::sleep(Duration::from_millis(5));
            }
            action();
        });
    }
}

fn identity(a: &Certificate) -> Identity {
    match a {
        Certificate::Own => Identity::from_pkcs8(
            include_bytes!("../data/test-cert.pem"),
            include_bytes!("../data/test-key.pem"),
        ),
        Certificate::Fetching => Identity::from_pkcs8(
            include_bytes!("../data/fetching-cert.pem"),
            include_bytes!("../data/foreign-key.pem"),
        ),
        Certificate::Foreign => Identity::from_pkcs8(
            include_bytes!("../data/foreign-cert.pem"),
            include_bytes!("../data/foreign-key.pem"),
        ),
    }
    .unwrap()
}

fn fingerprint_of(pem: &str) -> Fingerprint {
    let der = native_tls::Certificate::from_pem(pem.as_bytes())
        .unwrap()
        .to_der()
        .unwrap();
    Fingerprint(Sha256::digest(der).into())
}

type TlsChannel = TlsStream<TcpStream>;

fn read_more(s: &mut TlsChannel, state: &Mutex<State>, d: &mut Vec<u8>) -> std::io::Result<()> {
    let mut p = [0u8; 65536];
    let n = s.read(&mut p)?;
    if n == 0 {
        return Err(std::io::ErrorKind::UnexpectedEof.into());
    }
    state.lock().unwrap().bytes += n;
    d.extend(&p[..n]);
    Ok(())
}

fn http(mut s: TlsChannel, state: &Mutex<State>) -> std::io::Result<()> {
    let mut d = Vec::new();
    let (head, content) = loop {
        read_more(&mut s, state, &mut d)?;
        let Some(i) = d.windows(4).position(|w| w == b"\r\n\r\n") else {
            continue;
        };
        let head = String::from_utf8(d[..i].to_vec()).unwrap();
        let n = head
            .split("\r\n")
            .find_map(|z| z.strip_prefix("Content-Length: "))
            .map_or(0, |n| n.parse().unwrap());
        while d.len() < i + 4 + n {
            // Data of a job (Print-Job, Send-Document)
            if head.starts_with("POST /ipp/print") && d.len() > i + 8 && matches!(d[i + 7], 2 | 6) {
                state.lock().unwrap().sending = d.len();
                if !takes_more(state, d.len()) {
                    return Ok(());
                }
            }
            read_more(&mut s, state, &mut d)?;
        }
        break (head, d[i + 4..].to_vec());
    };
    let line = head.split(" HTTP").next().unwrap().to_owned();
    state.lock().unwrap().requests.push(line.clone());
    let (method, path) = line.split_once(' ').unwrap();
    let empty_reply =
        |code: &str| format!("HTTP/1.1 {code}\r\nCONTENT-LENGTH: 0\r\nConnection: close\r\n\r\n").into_bytes();
    let reply = match (method, path) {
        ("GET", "/eSCL/ScannerCapabilities") => state.lock().unwrap().capabilities.clone(),
        ("GET", "/eSCL/ScannerStatus") => if state.lock().unwrap().open.is_some() {
            PROCESSING
        } else {
            IDLE
        }
        .to_vec(),
        ("POST", "/eSCL/ScanJobs") => {
            let mut l = state.lock().unwrap();
            let l = &mut *l;
            match &mut l.acceptance {
                Acceptance::Busy(n) if *n > 0 => {
                    *n -= 1;
                    b"HTTP/1.1 503 Service Unavailable\r\nCONTENT-LENGTH: 0\r\nRETRY-AFTER: 20\r\nConnection: close\r\n\r\n".to_vec()
                }
                Acceptance::Raw(r) => r.clone(),
                _ if l.open.is_some() || l.epson_stuck || l.epson_waiting.is_some_and(|t| Instant::now() < t) => {
                    empty_reply("503 Service Unavailable")
                }
                a => {
                    l.created += 1;
                    let p = format!("/eSCL/ScanJobs/aaaaaaaa-0000-0000-0000-{:012}", l.created);
                    l.open = Some(p.clone());
                    if let Acceptance::Lost = a {
                        return Ok(());
                    }
                    format!("HTTP/1.1 201 Created\r\nCONTENT-LENGTH: 0\r\nLocation: https://192.168.0.50:443{p}\r\nConnection: close\r\n\r\n").into_bytes()
                }
            }
        }
        ("GET", p) if p.ends_with("/NextDocument") => {
            let (open, image, duration) = {
                let l = state.lock().unwrap();
                (l.open.clone(), l.image.clone(), l.image_duration)
            };
            if open.as_deref() != p.strip_suffix("/NextDocument") {
                empty_reply("404 Not Found")
            } else {
                return send_image(&mut s, image, duration);
            }
        }
        ("DELETE", p) => {
            let mut l = state.lock().unwrap();
            if l.close_failures > 0 {
                l.close_failures -= 1;
                empty_reply("500 Internal Server Error")
            } else if l.open.as_deref() == Some(p) {
                l.open = None;
                l.closed.push(p.to_owned());
                empty_reply("200 OK")
            } else {
                empty_reply("404 Not Found")
            }
        }
        ("POST", "/ipp/print") => match content[3] {
            2 | 6 => {
                let mut l = state.lock().unwrap();
                let i = content
                    .windows(4)
                    .position(|w| w == b"\x03\0\0\0" || w == b"\x03RaS")
                    .unwrap();
                l.printed.push(content[i + 1..].to_vec());
                l.job_open = false;
                if l.print_reply_lost {
                    return Ok(());
                }
                l.job_reply.clone().unwrap_or_else(|| ipp_reply(&[(2, "job-id", 7)]))
            }
            5 => {
                let mut l = state.lock().unwrap();
                match l.create_reply.clone() {
                    Some(r) if r.is_empty() => return Ok(()),
                    Some(r) => r,
                    None => {
                        (l.job_open, l.job_cancelled) = (true, false);
                        l.jobs_created += 1;
                        ipp_reply(&[(2, "job-id", 7)])
                    }
                }
            }
            8 => {
                let mut l = state.lock().unwrap();
                if l.cancel_refusals > 0 {
                    l.cancel_refusals -= 1;
                    ipp_status(0x0404)
                } else {
                    (l.job_open, l.job_cancelled) = (false, true);
                    ipp_status(0)
                }
            }
            9 => {
                let mut l = state.lock().unwrap();
                let now = if l.job_cancelled {
                    if l.cancel_delay > 0 {
                        l.cancel_delay -= 1;
                        5
                    } else {
                        7
                    }
                } else if l.job_open && l.job_state == 9 {
                    5
                } else {
                    l.job_state
                };
                ipp_reply(&[(2, "job-state", now)])
            }
            _ => state.lock().unwrap().ipp.clone(),
        },
        _ => empty_reply("400 Bad Request"),
    };
    s.write_all(&reply)?;
    s.shutdown()
}

/// Waits as long as the printer takes no data. `false` ends the connection.
fn takes_more(state: &Mutex<State>, received: usize) -> bool {
    loop {
        let l = state.lock().unwrap();
        if l.job_cancelled || l.drop_at.is_some_and(|n| received >= n) {
            return false;
        }
        if l.hold_at.is_none_or(|n| received < n) {
            return true;
        }
        drop(l);
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Reply without attributes
pub fn ipp_status(status: u16) -> Vec<u8> {
    let [a, b] = status.to_be_bytes();
    as_http("application/ipp", &[2, 0, a, b, 0, 0, 0, 1, 3])
}

pub fn ipp_reply(integers: &[(u8, &str, i32)]) -> Vec<u8> {
    let mut b = vec![2, 0, 0, 0, 0, 0, 0, 1];
    for (group, name, w) in integers {
        b.extend([*group, 0x21, 0, name.len() as u8]);
        b.extend(name.as_bytes());
        b.extend([0, 4]);
        b.extend(w.to_be_bytes());
    }
    b.push(3);
    as_http("application/ipp", &b)
}

pub fn as_http(content_type: &str, b: &[u8]) -> Vec<u8> {
    let mut a = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\r\n",
        b.len()
    )
    .into_bytes();
    a.extend(b);
    a
}

fn send_image(s: &mut TlsChannel, image: Image, duration: Duration) -> std::io::Result<()> {
    let head =
        b"HTTP/1.1 200 OK\r\nAccept-Range: none\r\nCONTENT-TYPE: image/jpeg\r\nTransfer-Encoding: chunked\r\n\r\n";
    let chunk = |s: &mut TlsChannel, d: &[u8]| {
        s.write_all(format!("{:x}\r\n", d.len()).as_bytes())?;
        s.write_all(d)?;
        s.write_all(b"\r\n")
    };
    let (data, until, hangs) = match image {
        Image::Raw(r) => {
            s.write_all(&r)?;
            return s.shutdown();
        }
        Image::Good => (IMAGE.clone(), 101, false),
        Image::Content(d) => (d, 101, false),
        Image::DropsAt(p) => (IMAGE.clone(), p, false),
        Image::HangsAt(p) => (IMAGE.clone(), p, true),
        Image::Endless => {
            s.write_all(head)?;
            loop {
                chunk(s, &[0x55; 50_000])?;
            }
        }
        Image::Trickles => {
            s.write_all(head)?;
            for b in IMAGE.iter() {
                chunk(s, &[*b])?;
                std::thread::sleep(Duration::from_millis(50));
            }
            return Ok(());
        }
    };
    s.write_all(head)?;
    for (i, t) in data.chunks(data.len().div_ceil(100).max(1)).enumerate() {
        if i >= until {
            if hangs {
                std::thread::sleep(Duration::from_secs(20));
            }
            return Ok(()); // Connection ends without the final chunk
        }
        chunk(s, t)?;
        std::thread::sleep(duration / 100);
    }
    if until == 100 {
        return Ok(());
    }
    s.write_all(b"0\r\n\r\n")?;
    s.shutdown()
}

/// Epson's scan session: frees the scanner only after all four steps arrived in the right order.
fn epson(mut s: TlsChannel, state: &Mutex<State>) -> std::io::Result<()> {
    let reply = |s: &mut TlsChannel, tag: u16, d: &[u8]| {
        let mut p = b"IS".to_vec();
        p.extend(tag.to_be_bytes());
        p.extend([0, 12]);
        p.extend((d.len() as u32).to_be_bytes());
        p.extend([0, 0]);
        p.extend(d);
        s.write_all(&p)
    };
    reply(&mut s, 0x8000, &[0, 0, 0, 0])?;
    for (tag, content, answer) in [
        (0x2100u16, &b"\x01\xa0\x04\0\0\x01\x2c"[..], &b"\x06"[..]),
        (0x2000, b"\x1c\x58", b"\x06"),
        (0x2000, b"FIN x0000000", &[b' '; 64]),
        (0x2101, b"", b"\x06"),
    ] {
        let mut k = [0u8; 12];
        s.read_exact(&mut k)?;
        state.lock().unwrap().epson_stuck = true;
        let mut d = vec![0u8; u32::from_be_bytes([k[6], k[7], k[8], k[9]]) as usize];
        s.read_exact(&mut d)?;
        state.lock().unwrap().bytes += 12 + d.len();
        if k[..2] != *b"IS" || k[2..4] != tag.to_be_bytes() || !d.ends_with(content) {
            return Ok(());
        }
        reply(&mut s, 0xa000, answer)?;
    }
    let mut l = state.lock().unwrap();
    (l.epson_waiting, l.epson_stuck) = (None, false);
    Ok(())
}

/// Scan with short deadlines and without callbacks.
pub fn scan(n: &Simulator, after_push: bool, cancel: &CancelToken) -> printer::Result<printer::escl::Scan> {
    let mut u = ScanContext {
        after_push,
        cancel: cancel.clone(),
        remember: &mut |_| Ok(()),
        phase: &mut |_| {},
        timeouts: Timeouts {
            busy: Duration::from_secs(3),
            image: Some(Duration::from_secs(3)),
            away: Duration::from_secs(1),
        },
    };
    printer::escl::scan(&n.printer, &SETTINGS, &mut u)
}
