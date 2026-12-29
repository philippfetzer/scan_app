//! Endurance check: feeds every parser with mutated captures and pure random data, one thread per parser.
//! Usage: `cargo run --profile checked --example fuzz -- <SECONDS> [SEED]`
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use printer::{discovery, epson, escl, http, ipp, jpeg, push_scan, snmp, xml};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    time::{Duration, Instant},
};

struct Rng(u64);

impl Rng {
    fn z(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.z() >> 11) as usize % n.max(1)
    }

    fn mutate(&mut self, templates: &[Vec<u8>]) -> Vec<u8> {
        if self.below(20) == 0 {
            let n = self.below(400);
            return (0..n).map(|_| self.z() as u8).collect();
        }
        let mut b = templates[self.below(templates.len())].clone();
        for _ in 0..=self.below(6) {
            if b.is_empty() {
                break;
            }
            let i = self.below(b.len());
            match self.below(9) {
                0 => b[i] ^= 1 << self.below(8),
                1 => b[i] = self.z() as u8,
                2 => b[i] = [0, 1, 0x7f, 0x80, 0xc0, 0xff, b'<', b'&'][self.below(8)],
                3 => b.truncate(i),
                4 => {
                    let n = self.below(64).min(b.len() - i);
                    b.drain(i..i + n);
                }
                5 => {
                    let n = self.below(200).min(b.len() - i);
                    let t = b[i..i + n].to_vec();
                    let j = self.below(b.len());
                    b.splice(j..j, t);
                }
                6 => {
                    let w = [0u32, 1, 0xffff, 0x7fff_ffff, 0x8000_0000, 0xffff_ffff][self.below(6)].to_be_bytes();
                    let n = 4.min(b.len() - i);
                    b[i..i + n].copy_from_slice(&w[4 - n..]);
                }
                7 => {
                    let other = &templates[self.below(templates.len())];
                    let j = self.below(other.len());
                    b.truncate(i);
                    b.extend(&other[j..]);
                }
                _ => {
                    let n = self.below(300);
                    let w = b[i];
                    b.splice(i..i, std::iter::repeat_n(w, n));
                }
            }
        }
        b
    }
}

fn image(colour: bool, progressive: bool) -> Vec<u8> {
    let (b, h) = (96u16, 80u16);
    let k = if colour { 3 } else { 1 };
    let p: Vec<u8> = (0..usize::from(b) * usize::from(h) * k)
        .map(|i| (i * i / 7 + i) as u8)
        .collect();
    let mut out = Vec::new();
    let mut e = jpeg_encoder::Encoder::new(&mut out, 70);
    e.set_progressive(progressive);
    e.set_restart_interval(4);
    e.encode(
        &p,
        b,
        h,
        if colour {
            jpeg_encoder::ColorType::Rgb
        } else {
            jpeg_encoder::ColorType::Luma
        },
    )
    .unwrap();
    out
}

type Check = (&'static str, Vec<Vec<u8>>, fn(&[u8]));

fn main() {
    let duration = Duration::from_secs(std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(10));
    let start: u64 = std::env::args()
        .nth(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0x9E37_79B9_7F4A_7C15);
    std::panic::set_hook(Box::new(|_| {}));
    let full = |b: &[u8]| b.to_vec();
    let content = |b: &[u8]| b[b.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4..].to_vec();
    let capabilities = include_bytes!("../tests/data/capabilities.http");
    let running = include_bytes!("../tests/data/status-processing.http");
    let ready = include_bytes!("../tests/data/status-idle.http");
    let ipp_capture = include_bytes!("../tests/data/ipp-attributes.http");
    let mut search = vec![2, 6, 0, 0, 0x5c, 0x20, 0, 0, 0, 0, 0, 0x0b, 0, 2, b'e', b'n', 0, 0];
    for t in [
        "service:NetScanMonitor-agent",
        "PID 11D0",
        "ClientName,IPAddress,EventPort",
        "",
    ] {
        search.extend((t.len() as u16).to_be_bytes());
        search.extend(t.as_bytes());
    }
    let x = "<?xml version=\"1.0\" ?><s:Envelope xmlns:s=\"u\"><s:Body><p:PushScan xmlns:p=\"v\"><PushScanIDIn>04</PushScanIDIn></p:PushScan></s:Body></s:Envelope>";
    let push_request = format!(
        "POST /PushScan HTTP/1.0\r\nContent-Length: {}\r\nx-uid: 1\r\n\r\n{x}",
        x.len()
    )
    .into_bytes();
    let reply = b"HTTP/1.1 201 Created\r\nCONTENT-LENGTH: 0\r\nLocation: https://192.168.0.50:443/eSCL/ScanJobs/aaaaaaaa-0000-0000-0000-000000000001\r\n\r\n";

    let checks: Vec<Check> = vec![
        (
            "http-head",
            vec![full(capabilities), full(ipp_capture), full(reply)],
            |b| {
                if let Ok(Some((k, i))) = http::split_head(b) {
                    assert!(i <= b.len() && (200..600).contains(&k.status));
                }
            },
        ),
        (
            "http-chunks",
            vec![
                b"3\r\nabc\r\nA;x=1\r\n0123456789\r\n0\r\n\r\n".to_vec(),
                b"40\r\n0123456789012345678901234567890123456789012345678901234567890123\r\n0\r\n\r\n".to_vec(),
            ],
            |b| {
                let mut s = http::ChunkDecoder::new(1000);
                let _ = b.chunks(7).try_for_each(|t| s.feed(t).map(|_| ()));
                assert!(s.data.len() <= 1000);
            },
        ),
        ("xml", vec![content(capabilities), content(running), x.into()], |b| {
            drop(xml::parse(b))
        }),
        ("scannerstatus", vec![content(running), content(ready)], |b| {
            drop(escl::interpret_status(b))
        }),
        (
            "job-address",
            vec![b"https://192.168.0.50:443/eSCL/ScanJobs/aaaaaaaa-0000".to_vec()],
            |b| {
                if let Ok(a) = escl::Job::parse(&String::from_utf8_lossy(b)) {
                    assert!(
                        a.path().starts_with("/eSCL/ScanJobs/")
                            && a.path().matches('/').count() == 3
                            && a.path().bytes().all(|b| b.is_ascii_graphic())
                    );
                }
            },
        ),
        ("ipp", vec![content(ipp_capture)], |b| {
            if let Ok(s) = ipp::parse(b).and_then(|a| ipp::interpret_status(&a)) {
                assert!(s.ink.iter().all(|t| t.percent.is_none_or(|p| p <= 100)));
            }
        }),
        ("mdns", vec![full(include_bytes!("../tests/data/mdns.bin"))], |b| {
            drop(discovery::parse_reply(b, [192, 168, 0, 50].into()))
        }),
        ("snmp", vec![full(include_bytes!("../tests/data/snmp.bin"))], |b| {
            _ = snmp::interpret(b)
        }),
        ("push-search", vec![search], |b| {
            if let Some(a) = push_scan::answer_search(b, "Name", [10, 0, 0, 1].into()) {
                assert_eq!(usize::from(u16::from_be_bytes([a[3], a[4]])), a.len());
            }
        }),
        ("push-request", vec![push_request], |b| drop(push_scan::parse_push(b))),
        (
            "epson-packet",
            vec![
                b"IS\xa0\0\0\x0c\0\0\0\x01\0\0\x06".to_vec(),
                [&b"IS\xa0\0\0\x0c\0\0\0\x40\0\0"[..], &[32; 64]].concat(),
            ],
            |b| drop(epson::read_packet(&mut &b[..])),
        ),
        (
            "jpeg",
            vec![image(true, false), image(false, false), image(true, true)],
            |b| {
                if let Ok((w, h)) = jpeg::check(b, 96, 80) {
                    assert!(w <= 160 && h <= 144);
                }
            },
        ),
    ];
    let threads: Vec<_> = checks
        .into_iter()
        .enumerate()
        .map(|(number, (name, templates, action))| {
            std::thread::spawn(move || {
                let mut z = Rng(start ^ (number as u64 + 1).wrapping_mul(0xD6E8_FEB8_6659_FD93));
                let (mut n, mut longest, mut errors) = (0u64, Duration::ZERO, 0);
                let end = Instant::now() + duration;
                while Instant::now() < end {
                    let b = z.mutate(&templates);
                    let s = Instant::now();
                    let r = catch_unwind(AssertUnwindSafe(|| action(&b)));
                    longest = longest.max(s.elapsed());
                    n += 1;
                    if r.is_err() {
                        errors += 1;
                        if errors <= 3 {
                            println!(
                                "PANIC {name}: {}",
                                b.iter().map(|b| format!("{b:02x}")).collect::<String>()
                            );
                        }
                    }
                }
                println!("{name}: {n} inputs, {errors} panics, longest {longest:?}");
                errors
            })
        })
        .collect();
    let errors: i32 = threads.into_iter().map(|f| f.join().unwrap_or(1)).sum();
    std::process::exit(i32::from(errors > 0));
}
