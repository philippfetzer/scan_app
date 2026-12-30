//! Parsers against captures and deliberately wrong input.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use printer::{
    Error, Fingerprint, discovery,
    escl::Job,
    http, ipp,
    snmp::{self, MaintenanceBox},
    xml,
};

const MDNS: &[u8] = include_bytes!("data/mdns.bin");
const SNMP: &[u8] = include_bytes!("data/snmp.bin");

#[test]
fn mdns_capture() {
    let ip = [192, 168, 0, 50].into();
    let v = discovery::parse_reply(MDNS, ip).unwrap();
    assert_eq!(
        (v.ip, v.uuid.as_str(), v.model.as_str()),
        (ip, "00000000-1111-2222-3333-444444444444", "EPSON ET-2950 Series")
    );
    assert!(
        discovery::parse_reply(MDNS, [192, 168, 0, 51].into()).is_none(),
        "sender does not match the address"
    );
    for n in 0..MDNS.len() {
        assert!(discovery::parse_reply(&MDNS[..n], ip).is_none(), "{n}");
    }
    // Name that points to itself
    let mut b = MDNS.to_vec();
    b[12..14].copy_from_slice(&[0xc0, 12]);
    assert!(discovery::parse_reply(&b, ip).is_none());
    assert!(!discovery::own_networks().unwrap().iter().any(|n| n.ip.is_loopback()));
    let n = discovery::Network {
        ip: [192, 168, 1, 36].into(),
        prefix: 24,
    };
    assert!(n.contains([192, 168, 1, 50].into()) && !n.contains([192, 168, 2, 50].into()) && !n.contains(n.ip));
    assert!(!discovery::Network { prefix: 32, ..n }.contains([192, 168, 1, 50].into()));
}

#[test]
fn texts_of_the_printer_stay_on_one_line() {
    let mut b = vec![2, 0, 0, 0, 0, 0, 0, 1, 4];
    for i in 0..100u8 {
        let value = [b"media\r\n1767000000000 forged\x1b[2J".to_vec(), vec![b'x'; 300]].concat();
        let name: &[u8] = if i == 0 { b"printer-state-reasons" } else { b"" };
        b.push(0x44);
        b.extend((name.len() as u16).to_be_bytes());
        b.extend(name);
        b.extend((value.len() as u16).to_be_bytes());
        b.extend(value);
    }
    b.push(3);
    let reasons = ipp::parse(&b).unwrap().texts("printer-state-reasons");
    assert_eq!(reasons.len(), 32);
    assert!(reasons[0].starts_with("media1767000000000 forged[2Jxxx") && reasons[0].len() == 128);
}

#[test]
fn maintenance_box() {
    assert_eq!(snmp::interpret(SNMP), MaintenanceBox::Good);
    let i = SNMP.windows(4).position(|w| w == [0x37, 3, 2, 0]).unwrap();
    for (w, expected) in [
        (1, MaintenanceBox::NearlyFull),
        (2, MaintenanceBox::Full),
        (9, MaintenanceBox::Unknown),
    ] {
        let mut b = SNMP.to_vec();
        b[i + 3] = w;
        assert_eq!(snmp::interpret(&b), expected);
    }
    assert_eq!(snmp::interpret(&SNMP[..i]), MaintenanceBox::Unknown);
    assert_eq!(snmp::interpret(b""), MaintenanceBox::Unknown);
}

#[test]
fn job_addresses() {
    for good in [
        "https://evil.example:1/eSCL/ScanJobs/12-ab",
        "/eSCL/ScanJobs/12-ab",
        "/eSCL/ScanJobs/12-ab/",
    ] {
        assert_eq!(Job::parse(good).unwrap().path(), "/eSCL/ScanJobs/12-ab");
    }
    for bad in [
        "",
        "http://x",
        "/other/1",
        "/eSCL/ScanJobs/",
        "/eSCL/ScanJobs/../x",
        "/eSCL/ScanJobs/a/b",
        "/eSCL/ScanJobs/a b",
        "/eSCL/ScanJobs/a\r\nX: 1",
        "/eSCL/ScanJobs/\u{e4}",
    ] {
        assert!(Job::parse(bad).is_err(), "{bad}");
    }
}

#[test]
fn chunks_in_arbitrary_pieces() {
    let d = b"3\r\nabc\r\nA;x=1\r\n0123456789\r\n0\r\n\r\n";
    for n in 1..=d.len() {
        let mut s = http::ChunkDecoder::new(13);
        let done = d.chunks(n).any(|t| s.feed(t).unwrap());
        assert!(done && s.data == b"abc0123456789", "{n}");
    }
    assert_eq!(http::ChunkDecoder::new(12).feed(d).unwrap_err(), Error::TooLarge);
    for bad in [&b"3\nabc"[..], b"3\r\nabcX", b"\r\n", b"0x3\r\nabc", b"+3\r\nabc"] {
        assert!(http::ChunkDecoder::new(99).feed(bad).is_err());
    }
}

#[test]
fn xml_limits() {
    let x =
        xml::parse(b"\r\n<?xml version=\"1.0\"?><a:w xmlns:a=\"u\"><b>1 &lt;&#65;<![CDATA[&]]></b><c/></a:w>").unwrap();
    assert_eq!(
        (x.children[0].name.as_str(), x.value("b"), x.value("c")),
        ("w", Some("1 <A&"), Some(""))
    );
    let bomb = "<!DOCTYPE x [<!ENTITY a \"aaaa\"><!ENTITY b \"&a;&a;\">]><x>&b;</x>";
    let deep = format!("{}{}", "<a>".repeat(100_000), "</a>".repeat(100_000));
    let many = format!("<a>{}</a>", "<b/>".repeat(10_000));
    for bad in [
        bomb,
        &deep,
        &many,
        "",
        "just text",
        "<a>",
        "<a></b>",
        "<a>&unknown;</a>",
    ] {
        assert!(xml::parse(bad.as_bytes()).is_err(), "{}", &bad[..bad.len().min(40)]);
    }
}

#[test]
fn ipp_lies_about_lengths() {
    let full = include_bytes!("data/ipp-attributes.http");
    let b = &full[full.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4..];
    let a = ipp::parse(b).unwrap();
    assert!(a.attributes.len() > 100);
    for n in 0..b.len() {
        assert!(ipp::parse(&b[..n]).is_err(), "{n}");
    }
    // Long name with many values: a few bytes must not take up lots of memory
    let head = [&b[..8], &[4, 0x44, 1, 0][..], &[b'a'; 256], &[0, 0]].concat();
    assert_eq!(ipp::parse(&head).unwrap_err(), Error::TooLarge);
    let mut many = [&b[..8], &[4, 0x44, 0, 1, b'a', 0, 0][..]].concat();
    many.extend([0x44, 0, 0, 0, 0].repeat(50_000));
    many.push(3);
    assert_eq!(ipp::parse(&many).unwrap_err(), Error::TooLarge);
    // Ink levels outside 0 to 100 are "unknown", not 255 %
    let mut u = b.to_vec();
    let i = b.windows(8).position(|w| w == [0, 4, 0, 0, 0, 77, 0x21, 0]).unwrap();
    u[i + 2..i + 6].copy_from_slice(&(-2i32).to_be_bytes());
    let s = ipp::interpret_status(&ipp::parse(&u).unwrap()).unwrap();
    assert_eq!((s.ink[0].percent, s.ink[1].percent), (None, Some(85)));
}

#[test]
fn fingerprint_text() {
    let t = "00ff".repeat(16);
    assert_eq!(t.parse::<Fingerprint>().unwrap().to_string(), t);
    assert_eq!(t.parse::<Fingerprint>().unwrap().short(), "00FF 00FF 00FF 00FF");
    for bad in [
        "",
        "zz",
        &"0".repeat(63),
        &"g".repeat(64),
        &"\u{e4}".repeat(32),
        &"+0".repeat(32),
    ] {
        assert!(bad.parse::<Fingerprint>().is_err());
    }
}
