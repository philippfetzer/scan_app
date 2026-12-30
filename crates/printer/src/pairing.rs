//! Setup and finding the printer again. This is the only place that accepts a new fingerprint.
use crate::{CancelToken, Error, Ports, Printer, Result, discovery, escl, ipp, net::Deadline, tls};
use std::{
    net::Ipv4Addr,
    time::{Duration, Instant},
};

const MODEL: &str = "ET-2950";
/// Forged replies can suggest many dead addresses
const SEARCH: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pairing {
    pub printer: Printer,
    pub model: String,
}

/// Reads the certificate on all three ports, then asks for model and identifier.
/// The user has chosen this device, so the app stores the result right away. From then on only this certificate counts.
pub fn pair(ip: Ipv4Addr, ports: Ports, cancel: &CancelToken) -> Result<Pairing> {
    let read_fingerprint = |port| tls::fingerprint(ip, port, &Deadline::new(Duration::from_secs(10), cancel));
    let fingerprint = read_fingerprint(ports.https)?;
    for port in [ports.ipps, ports.epson] {
        let found = read_fingerprint(port)?;
        if found != fingerprint {
            return Err(Error::UnknownCertificate { found });
        }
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
    from_suggestions(
        printer,
        discovery::find(&printer.uuid, Duration::from_secs(3), cancel)?
            .into_iter()
            .map(|v| v.ip),
        cancel,
    )
}

pub fn from_suggestions(
    printer: &Printer,
    addresses: impl IntoIterator<Item = Ipv4Addr>,
    cancel: &CancelToken,
) -> Result<Printer> {
    let mut last = Error::Unreachable;
    let start = Instant::now();
    for ip in addresses.into_iter().take_while(|_| start.elapsed() < SEARCH) {
        let candidate = Printer { ip, ..printer.clone() };
        match tls::connect(
            &candidate,
            candidate.ports.https,
            &Deadline::new(Duration::from_secs(8), cancel),
        ) {
            Ok(_) => return Ok(candidate),
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            // An impostor on the network must not hide the real printer: keep looking
            Err(f @ Error::UnknownCertificate { .. }) => last = f,
            Err(_) => {}
        }
    }
    Err(last)
}
