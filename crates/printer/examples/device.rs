//! Checks against the real printer. Never prints and never saves an image.
//! Usage: `cargo run --example device -- find | pair <IP> | status <IP> <FINGERPRINT> <UUID> | scans … <COUNT> | push … <MINUTES>`
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use printer::{
    CancelToken, Error, Ports, Printer, Result, discovery,
    escl::{self, Area, Resolution, Scan, ScanContext, ScanSettings, Timeouts},
    ipp, pairing,
    push_scan::{PushEvent, PushService, Throttle},
    snmp,
};
use std::{
    sync::mpsc::sync_channel,
    time::{Duration, Instant},
};

fn scan(printer: &Printer, w: ScanSettings, after_push: bool, cancel: &CancelToken) -> Result<Scan> {
    let mut u = ScanContext {
        after_push,
        cancel: cancel.clone(),
        remember: &mut |_| Ok(()),
        phase: &mut |_| {},
        timeouts: Timeouts::default(),
    };
    escl::scan(printer, &w, &mut u)
}

fn line(label: &str, s: Instant, r: &Result<Scan>) {
    match r {
        Ok(r) => println!(
            "{label}: ok after {:.1} s, {}x{}, {} KB, closed: {}",
            s.elapsed().as_secs_f32(),
            r.width,
            r.height,
            r.jpeg.len() / 1024,
            r.closed
        ),
        Err(f) => println!("{label}: FAILED after {:.1} s: {f:?}", s.elapsed().as_secs_f32()),
    }
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let no_cancel = CancelToken::new();
    let printer = || Printer {
        ip: a[1].parse().unwrap(),
        ports: Ports::default(),
        fingerprint: a[2].parse().unwrap(),
        uuid: a[3].clone(),
    };
    let count = || a[4].parse::<u32>().unwrap();
    let a4 = |resolution, colour| ScanSettings {
        resolution,
        colour,
        area: Area::A4,
    };
    match a[0].as_str() {
        "find" => println!("{:?}", discovery::discover(Duration::from_secs(3), &no_cancel)),
        "pair" => println!(
            "{:?}",
            pairing::pair(a[1].parse().unwrap(), Ports::default(), &no_cancel)
        ),
        "refind" => println!("{:?}", pairing::find_again(&printer(), &no_cancel)),
        "status" => {
            let printer = printer();
            println!(
                "{:?}\n{:?}\nMaintenance box {:?}",
                ipp::status(&printer, &no_cancel),
                escl::status(&printer, &no_cancel).map(|s| (s.idle, s.jobs.len())),
                snmp::maintenance_box(printer.ip)
            );
        }
        "scans" => {
            let printer = printer();
            let mut errors = 0;
            for i in 1..=count() {
                // Mostly the everyday case, with every other resolution mixed in and a deliberate cancel before every fifth scan
                let w = match i {
                    7 => a4(Resolution::Dpi600, true),
                    17 => a4(Resolution::Dpi1200, false),
                    n if n % 6 == 0 => a4(Resolution::Dpi100, true),
                    n if n % 4 == 0 => a4(Resolution::Dpi200, false),
                    n => a4(Resolution::Dpi300, n % 2 == 1),
                };
                if i % 5 == 0 {
                    let (cancel_job, s) = (CancelToken::new(), Instant::now());
                    let b = cancel_job.clone();
                    let t = std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(u64::from(i) * 400));
                        b.cancel();
                    });
                    let r = scan(&printer, w, false, &cancel_job);
                    println!(
                        "  Cancelled after {:.1} s, returned after {:.1} s: {:?}",
                        i as f32 * 0.4,
                        s.elapsed().as_secs_f32(),
                        r.map(|_| "done")
                    );
                    t.join().unwrap();
                }
                let s = Instant::now();
                let r = scan(&printer, w, false, &no_cancel);
                line(
                    &format!("{i:2} {:?} {}", w.resolution, if w.colour { "colour" } else { "grey" }),
                    s,
                    &r,
                );
                errors += u32::from(!r.is_ok_and(|r| r.closed));
            }
            println!(
                "Finished: {errors} failures, scanner {:?}",
                escl::status(&printer, &no_cancel).map(|s| s.idle)
            );
        }
        "push" => {
            // Accepts button presses and reports every change of the printer state along the way
            let printer = printer();
            let (s, e) = sync_channel(8);
            let throttle = Throttle::default();
            let mut service = PushService::start(&printer, "Me.Scan", &throttle, s.clone()).ok();
            let started = Instant::now();
            println!("ready: {}", service.is_some());
            let (mut number, mut last) = (0, String::new());
            while started.elapsed() < Duration::from_secs(60 * u64::from(count())) {
                let time = started.elapsed().as_secs();
                match e.recv_timeout(Duration::from_secs(4)) {
                    Ok(PushEvent::Pressed(target, permit)) => {
                        number += 1;
                        // Not known yet: does the scanner itself show that somebody pressed the button?
                        println!("[{time} s] Scanner: {:?}", escl::status(&printer, &no_cancel));
                        let s = Instant::now();
                        let r = scan(&printer, a4(Resolution::Dpi300, true), true, &no_cancel);
                        line(&format!("[{time} s] Press {number} {target:?}"), s, &r);
                        drop(permit);
                    }
                    Ok(PushEvent::Discarded(target)) => println!("[{time} s] discarded: {target:?}"),
                    Ok(PushEvent::Stopped) => {
                        println!("[{time} s] service stopped");
                        service = None;
                    }
                    Err(_) => {
                        let now = match ipp::status(&printer, &no_cancel) {
                            Ok(s) => format!("{:?}, accepts jobs: {}, {:?}", s.state, s.accepts_jobs, s.reasons),
                            Err(f) => format!("{f:?}"),
                        };
                        if now != last {
                            println!("[{time} s] Printer: {now}");
                            last = now;
                        }
                        if service.is_none() {
                            service = PushService::start(&printer, "Me.Scan", &throttle, s.clone()).ok();
                        }
                    }
                }
            }
        }
        _ => println!("{:?}", Error::Malformed("command")),
    }
}
