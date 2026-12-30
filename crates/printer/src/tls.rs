//! TLS through Windows. The certificate is self-signed, so only the stored fingerprint counts.
use crate::{
    Error, Fingerprint, Printer, Result,
    net::{Connection, Deadline},
};
use native_tls::{Protocol, TlsConnector, TlsStream};
use sha2::{Digest, Sha256};
use std::net::Ipv4Addr;

pub(crate) type TlsChannel = TlsStream<Connection>;

fn raw(ip: Ipv4Addr, port: u16, deadline: &Deadline) -> Result<(TlsChannel, Fingerprint)> {
    let tls = |_| Error::System("TLS not available".into());
    let v = TlsConnector::builder()
        // Fine because `connect` checks more strictly right afterwards than a certificate chain could
        .danger_accept_invalid_certs(true)
        .danger_accept_invalid_hostnames(true)
        .use_sni(false)
        .min_protocol_version(Some(Protocol::Tlsv12))
        .build()
        .map_err(tls)?;
    // Whoever does not get as far as a certificate is not the printer or cannot be reached.
    // Nothing was sent in any of these cases, so all of them allow to look for the printer elsewhere.
    let unreachable = |e| if e == Error::Timeout { Error::Unreachable } else { e };
    let l = Connection::connect(ip, port, deadline).map_err(unreachable)?;
    let s = v
        .connect(&ip.to_string(), l)
        .map_err(|_| unreachable(deadline.classify(Error::Unreachable)))?;
    let z = s.peer_certificate().ok().flatten().ok_or(Error::Unreachable)?;
    let der = z.to_der().map_err(|_| Error::Unreachable)?;
    Ok((s, Fingerprint(Sha256::digest(der).into())))
}

/// Connects and checks the fingerprint BEFORE the caller can send a single byte.
/// No request fails with [`Error::Unreachable`] or [`Error::UnknownCertificate`] later than here, so both mean that
/// nothing was sent.
pub(crate) fn connect(printer: &Printer, port: u16, deadline: &Deadline) -> Result<TlsChannel> {
    let (s, found) = raw(printer.ip, port, deadline)?;
    if found != printer.fingerprint {
        return Err(Error::UnknownCertificate { found });
    }
    Ok(s)
}

/// For setup only: reads the fingerprint and sends no data.
pub(crate) fn fingerprint(ip: Ipv4Addr, port: u16, deadline: &Deadline) -> Result<Fingerprint> {
    Ok(raw(ip, port, deadline)?.1)
}
