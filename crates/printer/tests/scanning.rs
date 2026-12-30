//! The crate against the simulated printer.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

mod simulator;

use printer::{
    CancelToken, Error, Printer, epson,
    escl::{self, Job, ScanContext, Timeouts},
    ipp::{self, PrinterState},
    jpeg, nozzle_check, pairing,
};
use simulator::{Acceptance, Certificate, IMAGE, Image, PRINTER_UUID, SETTINGS, Simulator, page, page_with, scan};
use std::time::{Duration, Instant};

fn no_cancel() -> CancelToken {
    CancelToken::new()
}

/// After every incident the next scan must succeed and no job may be left open.
fn recovers(n: &Simulator) {
    assert_eq!(n.state().open, None, "job was left open");
    n.state().acceptance = Acceptance::Normal;
    n.state().image = Image::Good;
    let s = scan(n, false, &no_cancel()).expect("next scan");
    assert!(s.closed && s.jpeg == *IMAGE);
    assert_eq!(n.state().open, None);
}

#[test]
fn pairing_reads_model_and_uuid() {
    let n = Simulator::new();
    let k = pairing::pair(n.printer.ip, n.printer.ports, &no_cancel()).unwrap();
    assert_eq!(k.printer, n.printer);
    assert_eq!(
        (k.model.as_str(), k.printer.uuid.as_str()),
        ("EPSON ET-2950 Series", PRINTER_UUID)
    );
}

#[test]
fn pairing_requires_same_certificate_and_right_model() {
    use Certificate::{Foreign, Own};
    let n = Simulator::with([127, 0, 0, 1].into(), [Own, Foreign, Own]);
    assert!(matches!(
        pairing::pair(n.printer.ip, n.printer.ports, &no_cancel()),
        Err(Error::UnknownCertificate { .. })
    ));
    assert_eq!(n.state().bytes, 0);
    // Epson's port may be busy with somebody else, and is checked when it is used
    let mut n = Simulator::with([127, 0, 0, 1].into(), [Own, Own, Foreign]);
    assert!(pairing::pair(n.printer.ip, n.printer.ports, &no_cancel()).is_ok());
    let before = n.state().bytes;
    assert!(matches!(
        epson::release(&n.printer, &no_cancel()),
        Err(Error::UnknownCertificate { .. })
    ));
    assert_eq!(n.state().bytes, before);
    n.printer.ports.epson = 1;
    assert!(pairing::pair(n.printer.ip, n.printer.ports, &no_cancel()).is_ok());
    let n = Simulator::new();
    let f = String::from_utf8(simulator::CAPABILITIES.to_vec())
        .unwrap()
        .replace("ET-2950", "ET-2850");
    n.state().capabilities = f.into_bytes();
    assert_eq!(
        pairing::pair(n.printer.ip, n.printer.ports, &no_cancel()).unwrap_err(),
        Error::WrongModel("EPSON ET-2850 Series".into())
    );
}

#[test]
fn unknown_certificate_gets_no_byte() {
    let n = Simulator::with(
        [127, 0, 0, 1].into(),
        [Certificate::Foreign, Certificate::Foreign, Certificate::Foreign],
    );
    let printer = &n.printer;
    let foreign = |f: Error| assert!(matches!(f, Error::UnknownCertificate { .. }), "{f:?}");
    foreign(scan(&n, false, &no_cancel()).unwrap_err());
    foreign(scan(&n, true, &no_cancel()).unwrap_err());
    foreign(ipp::status(printer, &no_cancel()).unwrap_err());
    foreign(escl::status(printer, &no_cancel()).unwrap_err());
    foreign(nozzle_check::print(printer, &no_cancel()).unwrap_err());
    foreign(escl::close_job(printer, &Job::parse("/eSCL/ScanJobs/x").unwrap()).unwrap_err());
    foreign(pairing::from_suggestions(printer, [printer.ip], &no_cancel()).unwrap_err());
    assert_eq!(n.state().bytes, 0);
}

#[test]
fn status_from_real_capture() {
    let n = Simulator::new();
    let s = ipp::status(&n.printer, &no_cancel()).unwrap();
    assert_eq!(
        (s.state, s.accepts_jobs, s.reasons.len()),
        (PrinterState::Idle, true, 0)
    );
    assert_eq!(
        s.ink.iter().map(|t| (t.name.as_str(), t.percent)).collect::<Vec<_>>(),
        [
            ("Black", Some(77)),
            ("Cyan", Some(85)),
            ("Magenta", Some(85)),
            ("Yellow", Some(85))
        ]
    );
    assert_eq!(s.paper.as_deref(), Some("iso_a4_210x297mm"));
    assert!(escl::status(&n.printer, &no_cancel()).unwrap().idle);
    n.state().open = Some("foreign".into());
    let e = escl::status(&n.printer, &no_cancel()).unwrap();
    assert!(!e.idle);
    assert_eq!(e.jobs.iter().map(|a| a.running).collect::<Vec<_>>(), [true, false]);
}

#[test]
fn scan_succeeds_and_job_is_remembered_first() {
    let n = Simulator::new();
    let mut remembered = Vec::new();
    let mut u = ScanContext {
        after_push: false,
        cancel: no_cancel(),
        remember: &mut |a| {
            assert!(!n.state().requests.iter().any(|z| z.contains("NextDocument")));
            remembered.push(a.clone());
            Ok(())
        },
        phase: &mut |_| {},
        timeouts: Timeouts::default(),
    };
    let s = escl::scan(&n.printer, &SETTINGS, &mut u).unwrap();
    assert_eq!((s.width, s.height, s.closed), (826, 1169, true));
    assert!(s.jpeg == *IMAGE);
    assert_eq!(remembered, [s.job]);
    recovers(&n);
}

#[test]
fn no_scan_without_remembering() {
    let n = Simulator::new();
    let mut u = ScanContext {
        after_push: false,
        cancel: no_cancel(),
        remember: &mut |_| Err("disk full".into()),
        phase: &mut |_| {},
        timeouts: Timeouts::default(),
    };
    assert_eq!(
        escl::scan(&n.printer, &SETTINGS, &mut u).unwrap_err(),
        Error::System("disk full".into())
    );
    recovers(&n);
}

#[test]
fn dropped_connections() {
    let n = Simulator::new();
    for p in [0, 1, 50, 99, 100] {
        n.state().image = Image::DropsAt(p);
        assert_eq!(
            scan(&n, false, &no_cancel()).unwrap_err(),
            Error::ConnectionLost,
            "{p} %"
        );
        recovers(&n);
    }
}

#[test]
fn wrong_and_malicious_images() {
    let n = Simulator::new();
    let short = |d: &[u8]| Image::Content(d.to_vec());
    let raw = |t: &str| Image::Raw(t.as_bytes().to_vec());
    let cases = [
        (short(b"\x89PNG\r\n\x1a\n0000"), Error::ImageIncomplete),
        (short(b"%PDF-1.4\n%%EOF"), Error::ImageIncomplete),
        (short(b"<html>Please sign in</html>"), Error::ImageIncomplete),
        (short(&[0; 5000]), Error::ImageIncomplete),
        (short(&page(400, 400, true)), Error::ImageMismatch),
        (short(&IMAGE[..IMAGE.len() / 2]), Error::ImageIncomplete),
        (Image::Endless, Error::TooLarge),
        (
            raw("HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n"),
            Error::ImageIncomplete,
        ),
        (
            raw("HTTP/1.1 200 OK\r\nContent-Length: 99999999999\r\n\r\nx"),
            Error::TooLarge,
        ),
        (
            raw("HTTP/1.1 200 OK\r\nContent-Length: 5\r\nContent-Length: 6\r\n\r\nabcdef"),
            Error::Malformed("conflicting length"),
        ),
        (raw("HTTP/1.1 200 OK\r\n\r\nabc"), Error::Malformed("missing length")),
        (
            raw("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nffffffffffffffffff\r\n"),
            Error::TooLarge,
        ),
        (
            raw("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n-1\r\n"),
            Error::Malformed("chunk encoding"),
        ),
        (
            raw("HTTP/1.1 302 Found\r\nLocation: https://evil.example/\r\nContent-Length: 0\r\n\r\n"),
            Error::Rejected(302),
        ),
        (
            raw("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n"),
            Error::ImageIncomplete,
        ),
        (raw("HTTP/1.1 500 X\r\n\r\n"), Error::Rejected(500)),
        (raw("SSH-2.0-OpenSSH\r\n\r\n"), Error::Malformed("status line")),
        (
            raw(&format!("HTTP/1.1 200 OK\r\nX: {}", "a".repeat(100_000))),
            Error::TooLarge,
        ),
    ];
    for (i, (image, expected)) in cases.into_iter().enumerate() {
        n.state().image = image;
        assert_eq!(scan(&n, false, &no_cancel()).unwrap_err(), expected, "case {i}");
        recovers(&n);
    }
}

#[test]
fn rejected_jobs() {
    let n = Simulator::new();
    let cases = [
        (
            "HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n",
            Error::Rejected(400),
        ),
        ("HTTP/1.1 401 X\r\nContent-Length: 0\r\n\r\n", Error::Rejected(401)),
        (
            "HTTP/1.1 307 X\r\nLocation: https://evil.example/eSCL/ScanJobs\r\nContent-Length: 0\r\n\r\n",
            Error::Rejected(307),
        ),
        ("HTTP/1.1 201 Created\r\nContent-Length: 0\r\n\r\n", Error::ReplyLost),
        (
            "HTTP/1.1 201 Created\r\nLocation: https://x/other/1\r\nContent-Length: 0\r\n\r\n",
            Error::ReplyLost,
        ),
        ("garbage\r\n\r\n", Error::ReplyLost),
    ];
    for (raw, expected) in cases {
        n.state().acceptance = Acceptance::Raw(raw.into());
        assert_eq!(scan(&n, false, &no_cancel()).unwrap_err(), expected, "{raw}");
        recovers(&n);
    }
}

#[test]
fn lost_reply_is_not_retried() {
    let n = Simulator::new();
    n.state().acceptance = Acceptance::Lost;
    assert_eq!(scan(&n, false, &no_cancel()).unwrap_err(), Error::ReplyLost);
    assert_eq!(n.state().created, 1);
}

#[test]
fn busy_waits_then_reports() {
    let n = Simulator::new();
    n.state().acceptance = Acceptance::Busy(2);
    assert!(scan(&n, false, &no_cancel()).is_ok());
    n.state().open = Some("/eSCL/ScanJobs/foreign".into());
    assert_eq!(scan(&n, false, &no_cancel()).unwrap_err(), Error::Busy);
    assert_eq!(
        n.state().open.as_deref(),
        Some("/eSCL/ScanJobs/foreign"),
        "foreign job must stay untouched"
    );
}

#[test]
fn time_limit() {
    let n = Simulator::new();
    for b in [Image::HangsAt(0), Image::HangsAt(50), Image::Trickles] {
        n.state().image = b;
        let s = Instant::now();
        assert_eq!(scan(&n, false, &no_cancel()).unwrap_err(), Error::Timeout);
        assert!(s.elapsed() < Duration::from_secs(5), "{:?}", s.elapsed());
        recovers(&n);
    }
}

#[test]
fn cancel_in_every_phase() {
    let n = Simulator::new();
    n.state().image_duration = Duration::from_millis(400);
    let (mut cancelled, mut done) = (0, 0);
    for ms in (0..900).step_by(15) {
        n.state().epson_waiting = Some(Instant::now() + Duration::from_millis(900));
        let a = no_cancel();
        let b = a.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(ms));
            b.cancel();
            Instant::now()
        });
        let r = scan(&n, true, &a);
        let end = Instant::now();
        let triggered = t.join().unwrap();
        match r {
            Ok(_) => done += 1,
            Err(f) => {
                assert_eq!(f, Error::Cancelled, "after {ms} ms");
                assert!(
                    end.saturating_duration_since(triggered) < Duration::from_secs(2),
                    "cancelling after {ms} ms took too long"
                );
                cancelled += 1;
            }
        }
        assert!(
            !n.state().epson_stuck,
            "scanner still reserved after cancelling at {ms} ms"
        );
        assert_eq!(n.state().open, None, "job left open after cancelling at {ms} ms");
    }
    assert!(cancelled > 20 && done > 3, "{cancelled} cancelled, {done} done");
    // Right after a cancel the next scan must succeed without outside help, too
    recovers(&n);
}

/// A caller repeats a scan after `Unreachable`, so that error must never appear once a job exists.
#[test]
fn network_drop_during_a_scan_never_starts_a_second_one() {
    let n = Simulator::new();
    let run = |comes_back: bool| {
        std::thread::scope(|scope| {
            escl::scan(
                &n.printer,
                &SETTINGS,
                &mut ScanContext {
                    after_push: false,
                    cancel: no_cancel(),
                    remember: &mut |_| {
                        n.state().away = true;
                        if comes_back {
                            scope.spawn(|| {
                                std::thread::sleep(Duration::from_millis(500));
                                n.state().away = false;
                            });
                        }
                        Ok(())
                    },
                    phase: &mut |_| {},
                    timeouts: Timeouts {
                        away: Duration::from_secs(2),
                        ..Timeouts::default()
                    },
                },
            )
        })
    };
    assert!(run(true).unwrap().jpeg == *IMAGE);
    assert_eq!(n.state().created, 1);
    recovers(&n);
    let before = n.state().created;
    assert_eq!(run(false).unwrap_err(), Error::ConnectionLost);
    assert_eq!(n.state().created, before + 1);
}

/// `Ok` is always a complete page. The caller sees by its own token that it was cancelled as well.
#[test]
fn cancelling_after_the_image_keeps_the_page() {
    let n = Simulator::new();
    let cancel = no_cancel();
    let s = escl::scan(
        &n.printer,
        &SETTINGS,
        &mut ScanContext {
            after_push: false,
            cancel: cancel.clone(),
            remember: &mut |_| Ok(()),
            phase: &mut |p| {
                if p == escl::Phase::Checking {
                    cancel.cancel();
                }
            },
            timeouts: Timeouts::default(),
        },
    )
    .unwrap();
    assert!(cancel.is_cancelled() && s.closed && s.jpeg == *IMAGE);
}

/// Another device took over the old address. It must count as unreachable, so that the app looks for the printer.
#[test]
fn device_without_encryption_is_not_the_printer() {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut p = Simulator::new().printer;
    p.ports.ipps = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut c in l.incoming().flatten() {
            use std::io::{Read, Write};
            let _ = c.read(&mut [0; 2000]);
            let _ = c.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n");
        }
    });
    assert_eq!(ipp::status(&p, &no_cancel()).unwrap_err(), Error::Unreachable);
}

#[test]
fn closing_is_retried_and_reported_honestly() {
    let n = Simulator::new();
    n.state().close_failures = 2;
    assert!(scan(&n, false, &no_cancel()).unwrap().closed);
    n.state().close_failures = 3;
    let s = scan(&n, false, &no_cancel()).unwrap();
    assert!(!s.closed && s.jpeg == *IMAGE, "the page itself must not get lost");
    // This is how the app cleans up after a crash
    escl::close_job(&n.printer, &Job::parse(s.job.path()).unwrap()).unwrap();
    escl::close_job(&n.printer, &s.job).unwrap();
    recovers(&n);
}

#[test]
fn epson_session_frees_the_scanner_after_a_push() {
    let n = Simulator::new();
    n.state().epson_waiting = Some(Instant::now() + Duration::from_secs(60));
    assert_eq!(scan(&n, false, &no_cancel()).unwrap_err(), Error::Busy);
    assert!(scan(&n, true, &no_cancel()).is_ok());
}

#[test]
fn new_address_needs_the_right_certificate() {
    let n = Simulator::new();
    let old = Printer {
        ip: [127, 0, 0, 9].into(),
        ..n.printer.clone()
    };
    assert_eq!(ipp::status(&old, &no_cancel()).unwrap_err(), Error::Unreachable);
    // An impostor on the same port, preceded by a dead address
    let foreign = Simulator::with(
        [127, 0, 0, 1].into(),
        [Certificate::Foreign, Certificate::Foreign, Certificate::Foreign],
    );
    let only_foreign = Printer {
        ports: foreign.printer.ports,
        ..old.clone()
    };
    assert!(matches!(
        pairing::from_suggestions(&only_foreign, [old.ip, foreign.printer.ip], &no_cancel()),
        Err(Error::UnknownCertificate { .. })
    ));
    assert_eq!(foreign.state().bytes, 0);
    let candidate = pairing::from_suggestions(&old, [old.ip, n.printer.ip], &no_cancel()).unwrap();
    assert_eq!(candidate, n.printer);
}

#[test]
fn silent_addresses_do_not_hide_the_printer() {
    let n = Simulator::with(
        [127, 0, 1, 200].into(),
        [Certificate::Own, Certificate::Own, Certificate::Own],
    );
    // They accept connections but never say anything
    let silent: Vec<_> = (1..=12)
        .map(|i| std::net::TcpListener::bind((std::net::Ipv4Addr::new(127, 0, 1, i), n.printer.ports.https)).unwrap())
        .collect();
    let addresses = || (1..=12).map(|i| [127, 0, 1, i].into()).chain([n.printer.ip]);
    let start = Instant::now();
    assert_eq!(
        pairing::from_suggestions(&n.printer, addresses(), &no_cancel()).unwrap(),
        n.printer
    );
    assert!(start.elapsed() < Duration::from_secs(3), "{:?}", start.elapsed());
    // Cancelling ends all attempts
    let cancel = CancelToken::new();
    let late = cancel.clone();
    let start = Instant::now();
    std::thread::scope(|s| {
        s.spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            late.cancel();
        });
        let r = pairing::from_suggestions(&n.printer, addresses().take(12), &cancel);
        assert_eq!(r.unwrap_err(), Error::Cancelled);
    });
    assert!(start.elapsed() < Duration::from_secs(2));
    drop(silent);
}

#[test]
fn nozzle_check_exactly_once() {
    let n = Simulator::new();
    assert_eq!(nozzle_check::print(&n.printer, &no_cancel()).unwrap(), Some(7));
    assert_eq!(n.state().printed, [nozzle_check::COMMAND]);
    assert_eq!(
        ipp::job_state(&n.printer, 7, &no_cancel()).unwrap(),
        ipp::JobState::Done
    );
    n.state().print_reply_lost = true;
    assert_eq!(
        nozzle_check::print(&n.printer, &no_cancel()).unwrap_err(),
        Error::ReplyLost
    );
    assert_eq!(n.state().printed.len(), 2, "no retry after a lost reply");
    n.state().ipp = simulator::ipp_reply(&[(4, "printer-state", 5)]);
    assert_eq!(nozzle_check::print(&n.printer, &no_cancel()).unwrap_err(), Error::Busy);
    assert_eq!(n.state().printed.len(), 2);
}

#[test]
fn nozzle_check_never_cleans() {
    let b = nozzle_check::COMMAND;
    assert!(!b.windows(2).any(|w| w == b"CH"));
    // Byte for byte the command that printed on the real device on 2026-12-29
    let expected = "0000001b0140454a4c20313238342e340a40454a4c20202020200a1b401b285208000052454d4f5445314e43020000001b0000001b401b285208000052454d4f5445314a450100001b000000";
    assert_eq!(b.iter().map(|b| format!("{b:02x}")).collect::<String>(), expected);
}

#[test]
fn every_truncated_image_is_detected() {
    for (colour, interval) in [(true, 0), (false, 0), (true, 7)] {
        let complete = page_with(160, 160, colour, |e| {
            if interval > 0 {
                e.set_restart_interval(interval)
            }
        });
        assert_eq!(jpeg::check(&complete, 160, 160).unwrap(), (160, 160));
        let padded = [&complete[..], &[0; 7]].concat();
        assert!(jpeg::check(&padded, 160, 160).is_ok(), "padding at the end is allowed");
        for n in 0..complete.len() {
            assert!(
                jpeg::check(&complete[..n], 160, 160).is_err(),
                "cut to {n} of {}",
                complete.len()
            );
            // Nasty case: truncated but with a valid end marker
            if n + 2 < complete.len() {
                let patched = [&complete[..n], &[0xff, 0xd9]].concat();
                assert!(
                    jpeg::check(&patched, 160, 160).is_err(),
                    "cut to {n} of {} with end marker",
                    complete.len()
                );
            }
        }
    }
}

#[test]
fn images_with_several_passes_are_rejected() {
    let progressive = page_with(160, 160, true, |e| e.set_progressive(true));
    assert_eq!(jpeg::check(&progressive, 160, 160).unwrap_err(), Error::ImageIncomplete);
    // If a piece including its restart marker is missing, the numbering no longer adds up
    let complete = page_with(160, 160, true, |e| e.set_restart_interval(7));
    let markers: Vec<_> = (0..complete.len() - 1)
        .filter(|i| complete[*i] == 0xff && (0xd0..=0xd7).contains(&complete[i + 1]))
        .collect();
    let gap = [&complete[..markers[1]], &complete[markers[2]..]].concat();
    assert_eq!(jpeg::check(&gap, 160, 160).unwrap_err(), Error::ImageIncomplete);
}

#[test]
fn vendored_tls_still_forbids_fetching() {
    let source = include_str!("../../../vendor/schannel/src/tls_stream.rs");
    assert!(
        source.contains("const FETCH_NOTHING: u32 = 0x4 | 0x2000 | 0x100;"),
        "see vendor/schannel/CHANGES.md"
    );
}

// The Schannel *server* also attempts issuer retrieval. Use the Python standard
// library's OpenSSL server so that the loopback trap observes only the client.
#[test]
fn certificate_fetches_nothing() {
    use std::{
        io::{BufRead, BufReader},
        os::windows::process::CommandExt,
        process::{Command, Stdio},
    };
    let trap = std::net::TcpListener::bind(("127.0.0.1", simulator::FETCH_PORT)).unwrap();
    trap.set_nonblocking(true).unwrap();
    let mut server = Command::new("python")
        .args(["-I", "-u", "tests/simulator/certificate_server.py"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .creation_flags(0x0800_0000)
        .stdout(Stdio::piped())
        .spawn()
        .expect("Python 3 with ssl is required for the TLS test");
    let mut output = BufReader::new(server.stdout.take().unwrap());
    let mut line = String::new();
    output.read_line(&mut line).unwrap();
    let port = line.trim().parse().expect("test server did not start");
    assert_eq!(trap.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    let mut printer = Simulator::new().printer;
    printer.ports.ipps = port;
    let s = Instant::now();
    let r = ipp::status(&printer, &no_cancel());
    let elapsed = s.elapsed();
    assert!(server.wait().unwrap().success());
    assert!(
        matches!(r, Err(Error::UnknownCertificate { .. })),
        "{r:?} after {:?}",
        s.elapsed()
    );
    assert!(
        trap.accept().is_err(),
        "Windows contacted an address from the unknown certificate"
    );
    assert!(elapsed < Duration::from_secs(2));
}

#[test]
fn silent_device_does_not_block_cancelling() {
    // Accepts connections and stays silent
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let p = l.local_addr().unwrap().port();
    let mut n = Simulator::new();
    n.printer.ports = printer::Ports {
        https: p,
        ipps: p,
        epson: p,
    };
    for after_push in [false, true] {
        let a = no_cancel();
        let b = a.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            b.cancel();
        });
        let s = Instant::now();
        assert_eq!(scan(&n, after_push, &a).unwrap_err(), Error::Cancelled);
        assert!(s.elapsed() < Duration::from_millis(900), "{:?}", s.elapsed());
    }
    let s = Instant::now();
    assert!(escl::close_job(&n.printer, &Job::parse("/eSCL/ScanJobs/x").unwrap()).is_err());
    assert!(s.elapsed() < Duration::from_secs(12));
}

#[test]
fn created_job_without_length_gets_closed() {
    let n = Simulator::new();
    n.state().open = Some("/eSCL/ScanJobs/a1".into());
    n.state().acceptance = Acceptance::Raw(b"HTTP/1.1 201 Created\r\nLocation: /eSCL/ScanJobs/a1\r\n\r\n".to_vec());
    assert!(scan(&n, false, &no_cancel()).is_ok());
    recovers(&n);
}

/// Printer status with one hint, otherwise as sent by the device
fn with_hint(state: i32, hint: &str) -> Vec<u8> {
    let mut b = simulator::ipp_reply(&[(4, "printer-state", state)]);
    b.pop();
    b.extend([0x44, 0, 21]);
    b.extend(b"printer-state-reasons");
    b.extend([0, hint.len() as u8]);
    b.extend(hint.as_bytes());
    b.push(3);
    simulator::as_http("application/ipp", simulator::body(&b))
}

#[test]
fn nozzle_check_only_when_possible() {
    let n = Simulator::new();
    // Low ink does not explain why the printer is busy
    n.state().ipp = with_hint(4, "marker-supply-low-warning");
    assert_eq!(nozzle_check::print(&n.printer, &no_cancel()).unwrap_err(), Error::Busy);
    // This is how the real device reports missing paper: idle, with just a hint
    n.state().ipp = with_hint(3, "media-empty-report");
    assert_eq!(
        nozzle_check::print(&n.printer, &no_cancel()).unwrap_err(),
        Error::PrinterReports(vec!["media-empty-report".into()])
    );
    assert!(n.state().printed.is_empty());
}

#[test]
fn uncertain_print_is_not_a_success() {
    let n = Simulator::new();
    for reply in [simulator::ipp_reply(&[]), simulator::ipp_reply(&[(2, "job-id", 0)])] {
        n.state().job_reply = Some(reply);
        assert_eq!(nozzle_check::print(&n.printer, &no_cancel()), Err(Error::ReplyLost));
    }
    assert_eq!(n.state().printed.len(), 2);
}
