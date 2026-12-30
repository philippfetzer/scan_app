//! The panel button service over real sockets on the local machine.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use printer::{
    Error,
    push_scan::{PushEvent, PushRequest, PushService, Target, Throttle, answer_search, clean_name, parse_push},
};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::mpsc::{Receiver, sync_channel};
use std::time::{Duration, Instant};

const PRINTER: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 1);

fn free_address() -> SocketAddr {
    // Windows reserves blocks of 100 TCP ports for itself, so a free UDP port is often no free TCP port
    let l = TcpListener::bind((PRINTER, 0)).unwrap();
    l.local_addr().unwrap()
}

fn service(throttle: &Throttle) -> (PushService, Receiver<PushEvent>, SocketAddr) {
    for _ in 0..20 {
        let (s, e) = sync_channel(8);
        let a = free_address();
        if let Ok(d) = PushService::start_on(a, PRINTER, "Test-PC", throttle, s) {
            return (d, e, a);
        }
    }
    panic!("no free port");
}

pub fn search() -> Vec<u8> {
    let mut b = vec![2, 6, 0, 0, 0x5c, 0x20, 0, 0, 0, 0, 0, 0x0b, 0, 2, b'e', b'n', 0, 0];
    for t in [
        "service:NetScanMonitor-agent",
        "PID 11D0",
        "ClientName,IPAddress,EventPort",
        "",
    ] {
        b.extend((t.len() as u16).to_be_bytes());
        b.extend(t.as_bytes());
    }
    b
}

fn push_request(id: &str) -> String {
    let x = format!(
        "<?xml version=\"1.0\" ?><s:Envelope xmlns:s=\"http://www.w3.org/2003/05/soap-envelope\"><s:Body><p:PushScan xmlns:p=\"http://schema.epson.net/EpsonNet/Scan/2004/pushscan\"><ProductNameIn>PID 11D0</ProductNameIn><IPAddressIn>01020304</IPAddressIn><PushScanIDIn>{id}</PushScanIDIn></p:PushScan></s:Body></s:Envelope>"
    );
    format!(
        "POST /PushScan HTTP/1.0\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nx-protocol-version: 2.00\r\nx-uid: 41\r\n\r\n{x}",
        x.len()
    )
}

fn send(a: SocketAddr, id: &str) -> String {
    let mut c = TcpStream::connect(a).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(6))).unwrap();
    c.write_all(push_request(id).as_bytes()).unwrap();
    let mut t = String::new();
    let _ = c.read_to_string(&mut t);
    t
}

#[test]
fn search_and_press() {
    let (d, e, a) = service(&Throttle::default());
    assert!(d.healthy_at(std::net::Ipv4Addr::LOCALHOST));
    assert!(!d.healthy_at(std::net::Ipv4Addr::new(192, 0, 2, 1)));
    let u = UdpSocket::bind((PRINTER, 0)).unwrap();
    u.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    u.send_to(b"garbage", a).unwrap();
    u.send_to(&search(), a).unwrap();
    let mut p = [0u8; 500];
    let n = u.recv(&mut p).unwrap();
    assert!(String::from_utf8_lossy(&p[..n]).contains("(ClientName=Test-PC),(IPAddress=127.0.0.1),(EventPort=2968)"));

    let r = send(a, "02");
    assert!(
        r.contains("x-uid : 41") && r.contains("<StatusOut>OK</StatusOut>"),
        "{r}"
    );
    let PushEvent::Pressed(Target::Pdf, permit) = e.recv_timeout(Duration::from_secs(2)).unwrap() else {
        panic!()
    };
    // While the scan is running, every further press is discarded, and the first one visibly
    send(a, "01");
    assert!(matches!(
        e.recv_timeout(Duration::from_secs(2)).unwrap(),
        PushEvent::Discarded(Target::Jpeg)
    ));
    drop(permit);
    assert!(send(a, "99").contains("<StatusOut>NG</StatusOut>"));
    assert!(e.recv_timeout(Duration::from_millis(200)).is_err());

    let s = Instant::now();
    drop(d);
    assert!(
        s.elapsed() < Duration::from_secs(1),
        "service stops too slowly: {:?}",
        s.elapsed()
    );
    assert!(
        TcpStream::connect_timeout(&a, Duration::from_millis(300)).is_err(),
        "something is still listening"
    );
}

#[test]
fn hundred_presses_one_scan() {
    let (_d, e, a) = service(&Throttle::default());
    let start = Instant::now();
    let counter = std::thread::spawn(move || {
        let (mut accepted, mut discarded) = (0, 0);
        while let Ok(x) = e.recv_timeout(Duration::from_secs(2)) {
            match x {
                PushEvent::Pressed(_, permit) => {
                    accepted += 1;
                    drop(permit); // worst case: the scan is done immediately
                }
                PushEvent::Discarded(_) => discarded += 1,
                PushEvent::Stopped => panic!(),
            }
        }
        (accepted, discarded)
    });
    for i in 0..100u32 {
        assert!(send(a, "01").contains("OK"));
        std::thread::sleep((Duration::from_millis(95) * (i + 1)).saturating_sub(start.elapsed()));
    }
    assert!(start.elapsed() < Duration::from_secs(10));
    assert_eq!(counter.join().unwrap(), (1, 1), "one scan and one notice");
}

#[test]
fn foreign_senders_and_slow_connections() {
    let (_d, e, a) = service(&Throttle::default());
    // Another device on the network
    let s = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::STREAM, None).unwrap();
    s.bind(&SocketAddr::from(([127, 0, 0, 2], 0)).into()).unwrap();
    s.connect(&a.into()).unwrap();
    let mut s: TcpStream = s.into();
    let _ = s.write_all(push_request("01").as_bytes());
    let u = UdpSocket::bind(("127.0.0.2", 0)).unwrap();
    u.set_read_timeout(Some(Duration::from_millis(500))).unwrap();
    u.send_to(&search(), a).unwrap();
    assert!(u.recv(&mut [0; 500]).is_err());
    assert!(e.recv_timeout(Duration::from_millis(500)).is_err());
    // Connections that say nothing do not keep the button from working. The oldest ones make room.
    let mut silent: Vec<_> = (0..12)
        .map(|_| {
            std::thread::sleep(Duration::from_millis(20));
            TcpStream::connect(a).unwrap()
        })
        .collect();
    assert!(send(a, "01").contains("OK"));
    assert!(matches!(
        e.recv_timeout(Duration::from_secs(2)).unwrap(),
        PushEvent::Pressed(Target::Jpeg, _)
    ));
    let start = Instant::now();
    assert!(matches!(silent[0].read(&mut [0; 9]), Ok(0) | Err(_)));
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "the oldest one is closed at once"
    );
    // The others end after 5 seconds
    assert!(matches!(silent[11].read(&mut [0; 9]), Ok(0) | Err(_)));
    assert!(start.elapsed() < Duration::from_secs(6));
}

#[test]
fn port_in_use_is_detected() {
    let t = Throttle::default();
    let (d, _e, a) = service(&t);
    let (s, _r) = sync_channel(1);
    assert_eq!(
        PushService::start_on(a, PRINTER, "X", &t, s.clone()).unwrap_err(),
        Error::PortInUse
    );
    drop(d);
    let second = PushService::start_on(a, PRINTER, "X", &t, s.clone());
    assert!(
        second.is_ok(),
        "the port must be free again right after stopping: {second:?}"
    );
    assert_eq!(
        PushService::start_on(([203, 0, 113, 7], 2968).into(), PRINTER, "X", &t, s).unwrap_err(),
        Error::Unreachable
    );
}

#[test]
fn restart_allows_no_second_scan() {
    let t = Throttle::default();
    let (d, e, a) = service(&t);
    send(a, "01");
    let PushEvent::Pressed(_, permit) = e.recv_timeout(Duration::from_secs(2)).unwrap() else {
        panic!()
    };
    // One connection stays open and only speaks up after the service has ended
    let mut late = TcpStream::connect(a).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    drop(d);
    let _ = late.write_all(push_request("01").as_bytes());
    assert!(
        e.recv_timeout(Duration::from_millis(500)).is_err(),
        "event after the service ended"
    );
    let (_d, e, a) = service(&t);
    send(a, "01");
    assert!(matches!(
        e.recv_timeout(Duration::from_secs(2)).unwrap(),
        PushEvent::Discarded(_)
    ));
    drop(permit);
}

#[test]
fn throttle() {
    let t = Throttle::default();
    let s = Instant::now();
    let running = t.try_start(s);
    assert!(running.is_some());
    assert!(
        t.try_start(s + Duration::from_secs(60)).is_none(),
        "a scan is still running"
    );
    drop(running);
    assert!(t.try_start(s + Duration::from_secs(9)).is_none());
    // Somebody who never stops: 35 seconds per page
    let quick = Throttle::default();
    assert!((0..70).all(|i| quick.try_start(s + Duration::from_secs(35 * i)).is_some()));
    // Something that presses the button all the time
    let count = |from: u64| {
        (from..from + 360)
            .filter(|i| t.try_start(s + Duration::from_secs(10 * i)).is_some())
            .count()
    };
    assert_eq!((count(1), count(361)), (89, 60), "hourly limit");
    // Afterwards the button works again after a minute
    assert!(t.try_start(s + Duration::from_secs(7200 + 60)).is_some());
}

#[test]
fn few_notices_about_discarded_presses() {
    let t = Throttle::default();
    let s = Instant::now();
    let told: Vec<_> = (0..70).filter(|i| t.may_tell(s + Duration::from_secs(*i))).collect();
    assert_eq!(told, [0, 30, 60]);
}

#[test]
fn reply_matches_original() {
    let ip = "192.168.0.50".parse().unwrap();
    let a = answer_search(&search(), "WIN-LAPTOP01", ip).unwrap();
    assert_eq!(a.len(), 0x58);
    assert_eq!(a[..16], [2, 7, 0, 0, 0x58, 0, 0, 0, 0, 0, 0, 0x0b, 0, 2, b'e', b'n']);
    for n in 0..46 {
        assert!(answer_search(&search()[..n], "X", ip).is_none(), "{n}");
    }
}

#[test]
fn names_and_requests() {
    assert_eq!(clean_name("LivingRoom),(EventPort=1"), "LivingRoomEvent");
    assert_eq!(clean_name("日本語"), "PC");
    assert_eq!(clean_name("  A b "), "A b");
    assert_eq!(clean_name("Me.Scan"), "Me.Scan");
    let printer = push_request("04");
    for n in 0..printer.len() {
        assert_eq!(
            parse_push(&printer.as_bytes()[..n]).unwrap(),
            PushRequest::Incomplete,
            "{n}"
        );
    }
    assert_eq!(
        parse_push(printer.as_bytes()).unwrap(),
        PushRequest::Complete(41, Some(Target::Preview))
    );
    assert_eq!(
        parse_push(printer.replace("/PushScan ", "/Another ").as_bytes()).unwrap(),
        PushRequest::Complete(41, None)
    );
    assert_eq!(
        parse_push(b"POST /PushScan HTTP/1.0\r\nContent-Length: 4000000000\r\n\r\n").unwrap_err(),
        Error::TooLarge
    );
}
