//! Setup and finding the printer again. This is the only place that accepts a new fingerprint.
use crate::{CancelToken, Error, Ports, Printer, Result, discovery, escl, ipp, net::Deadline, tls};
use std::{
    hash::{BuildHasher, RandomState},
    net::Ipv4Addr,
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

const MODEL: &str = "ET-2950";
/// Forged replies can suggest many dead addresses
const SEARCH: Duration = Duration::from_secs(60);
/// Addresses asked at the same time, so that a few silent ones cannot use up the search
const AT_ONCE: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pairing {
    pub printer: Printer,
    pub model: String,
}

/// Reads the certificate, then asks for model and identifier. Epson's own port is left alone: it takes one connection at
/// a time and may refuse all others after one without a request. Its certificate is checked whenever it is used.
/// The user has chosen this device, so the app stores the result right away. From then on only this certificate counts.
pub fn pair(ip: Ipv4Addr, ports: Ports, cancel: &CancelToken) -> Result<Pairing> {
    let read_fingerprint = |port| tls::fingerprint(ip, port, &Deadline::new(Duration::from_secs(10), cancel));
    let fingerprint = read_fingerprint(ports.https)?;
    let found = read_fingerprint(ports.ipps)?;
    if found != fingerprint {
        return Err(Error::UnknownCertificate { found });
    }
    let mut printer = Printer {
        ip,
        ports,
        fingerprint,
        uuid: String::new(),
    };
    let (model, uuid) = escl::identify(&printer, cancel)?;
    for m in [&model, &ipp::model(&printer, cancel)?] {
        if !m.contains(MODEL) {
            return Err(Error::WrongModel(
                m.chars().filter(|c| !c.is_control()).take(64).collect(),
            ));
        }
    }
    printer.uuid = uuid;
    Ok(Pairing { printer, model })
}

/// Looks for the paired printer at a new address. mDNS only suggests, the certificate decides.
pub fn find_again(printer: &Printer, cancel: &CancelToken) -> Result<Printer> {
    let mut found = discovery::find(&printer.uuid, Duration::from_secs(3), cancel)?;
    // Nobody can choose an address that always comes first
    let order = RandomState::new();
    found.sort_by_cached_key(|v| order.hash_one(v.ip));
    from_suggestions(printer, found.into_iter().map(|v| v.ip), cancel)
}

/// Asks several addresses at a time. Only the certificate decides, the first one that has it wins.
pub fn from_suggestions(
    printer: &Printer,
    addresses: impl IntoIterator<Item = Ipv4Addr>,
    cancel: &CancelToken,
) -> Result<Printer> {
    let start = Instant::now();
    let addresses: Vec<_> = addresses.into_iter().collect();
    let count = addresses.len().min(AT_ONCE);
    let rest = Mutex::new(addresses.into_iter());
    let result = Mutex::new(Err(Error::Unreachable));
    // Ends the other attempts as soon as the printer is found
    let stop = CancelToken::new();
    let next = || {
        let mut rest = rest.lock().unwrap_or_else(PoisonError::into_inner);
        rest.next().filter(|_| start.elapsed() < SEARCH && !stop.is_cancelled())
    };
    let ask = || {
        while let Some(ip) = next() {
            let candidate = Printer { ip, ..printer.clone() };
            let answer = tls::connect(
                &candidate,
                candidate.ports.https,
                &Deadline::new(Duration::from_secs(8), &stop),
            );
            let mut result = result.lock().unwrap_or_else(PoisonError::into_inner);
            match answer {
                Ok(_) => {
                    stop.cancel();
                    *result = Ok(candidate);
                }
                // An impostor on the network must not hide the real printer: keep looking
                Err(f @ Error::UnknownCertificate { .. }) if result.is_err() => *result = Err(f),
                Err(_) => {}
            }
        }
    };
    std::thread::scope(|scope| {
        let threads: Vec<_> = (0..count)
            .filter_map(|_| {
                let thread = std::thread::Builder::new().stack_size(256 * 1024);
                thread.spawn_scoped(scope, ask).ok()
            })
            .collect();
        if threads.is_empty() && count > 0 {
            return Err(Error::System("threads".into()));
        }
        while threads.iter().any(|t| !t.is_finished()) {
            if cancel.is_cancelled() {
                stop.cancel();
            }
            // The tray waits here again and again while the printer is off
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(())
    })?;
    let result = result.into_inner().unwrap_or_else(PoisonError::into_inner);
    // What was found counts even if cancelling came at the same time
    if result.is_err() && cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    result
}
