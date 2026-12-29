//! After a button press the printer waits about 31 seconds for Epson's own scan software. This short session
//! on port 1865 (reserve, finish, release) frees it for eSCL right away. It contains no scan command.
use crate::{CancelToken, Error, Printer, Result, net::Deadline, tls};
use std::io::{Read, Write};
use std::time::Duration;

fn packet(command: u16, data: &[u8], reply: Option<u32>) -> Vec<u8> {
    let extra = if reply.is_some() { 8 } else { 0 };
    let mut p = b"IS".to_vec();
    p.extend(command.to_be_bytes());
    p.extend([0, 12]);
    p.extend((data.len() as u32 + extra).to_be_bytes());
    p.extend([0, 0]);
    if let Some(n) = reply {
        p.extend((data.len() as u32).to_be_bytes());
        p.extend(n.to_be_bytes());
    }
    p.extend(data);
    p
}

/// Reads one reply packet and returns its payload.
pub fn read_packet(s: &mut impl Read) -> Result<Vec<u8>> {
    let mut k = [0u8; 12];
    s.read_exact(&mut k).map_err(|_| Error::ConnectionLost)?;
    let [b'I', b'S', _, _, _, offset, a, b, c, d, _, _] = k else {
        return Err(Error::Malformed("Epson packet"));
    };
    let n = u32::from_be_bytes([a, b, c, d]);
    if n > 4096 {
        return Err(Error::TooLarge);
    }
    let offset = usize::from(offset).saturating_sub(12);
    let mut content = vec![0u8; offset + n as usize];
    s.read_exact(&mut content).map_err(|_| Error::ConnectionLost)?;
    Ok(content.split_off(offset))
}

/// Only connecting can be cancelled. Once a reservation has started it is always released again,
/// otherwise the scanner would stay busy. That takes 5 seconds at most.
pub fn release(printer: &Printer, cancel: &CancelToken) -> Result<()> {
    let before = Deadline::new(Duration::from_secs(5), cancel);
    let mut s = tls::connect(printer, printer.ports.epson, &before)?;
    read_packet(&mut s).map_err(|f| before.classify(f))?;
    before.check()?;
    let deadline = Deadline::fixed(Duration::from_secs(5));
    s.get_mut().deadline = deadline.clone();
    let mut ask = |p: Vec<u8>| {
        s.write_all(&p).map_err(|_| Error::ConnectionLost)?;
        read_packet(&mut s)
    };
    let r = match ask(packet(0x2100, &[1, 0xa0, 4, 0, 0, 1, 0x2c], None)) {
        Ok(a) if a.first() == Some(&6) => {
            let end = ask(packet(0x2000, &[0x1c, 0x58], Some(1)))
                .and_then(|_| ask(packet(0x2000, b"FIN x0000000", Some(64))));
            ask(packet(0x2101, &[], None)).and(end)
        }
        Ok(_) => Err(Error::Busy),
        Err(f) => Err(f),
    };
    let _ = s.shutdown();
    r.map(|_| ()).map_err(|f| deadline.classify(f))?;
    if cancel.is_cancelled() {
        Err(Error::Cancelled)
    } else {
        Ok(())
    }
}
