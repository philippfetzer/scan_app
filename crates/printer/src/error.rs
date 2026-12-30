use std::fmt;

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Everything that can go wrong. The user interface translates these cases, `Display` is only for logs.
/// No case ever contains document content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// Off, asleep, wrong address, no network, or no device with encryption. Nothing was sent.
    Unreachable,
    /// A different device than the paired one answered. Nothing was sent.
    UnknownCertificate {
        found: crate::Fingerprint,
    },
    Timeout,
    Cancelled,
    /// The connection ended in the middle of a transfer.
    ConnectionLost,
    /// A job was sent but the reply got lost. Whether it is running is unknown. Never retry automatically.
    ReplyLost,
    TooLarge,
    Malformed(&'static str),
    /// Still in use by the control panel or another device after waiting.
    Busy,
    Rejected(u16),
    /// The printer itself reports a problem, for example `media-empty`.
    PrinterReports(Vec<String>),
    ImageIncomplete,
    ImageMismatch,
    /// Only the ET-2950 is supported.
    WrongModel(String),
    PortInUse,
    System(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreachable => f.write_str("printer not reachable"),
            Self::UnknownCertificate { found } => write!(f, "blocked: unknown certificate {found}"),
            Self::Timeout => f.write_str("timed out"),
            Self::Cancelled => f.write_str("cancelled"),
            Self::ConnectionLost => f.write_str("connection lost"),
            Self::ReplyLost => f.write_str("reply to the job was lost, its state is unknown"),
            Self::TooLarge => f.write_str("reply too large"),
            Self::Malformed(what) => write!(f, "malformed reply: {what}"),
            Self::Busy => f.write_str("printer is busy"),
            Self::Rejected(s) => write!(f, "rejected by the printer ({s})"),
            Self::PrinterReports(printer) => write!(f, "printer reports {}", printer.join(", ")),
            Self::ImageIncomplete => f.write_str("image incomplete or damaged"),
            Self::ImageMismatch => f.write_str("image does not match the job"),
            Self::WrongModel(m) => write!(f, "model not supported: {m}"),
            Self::PortInUse => f.write_str("port in use by another program"),
            Self::System(t) => write!(f, "system: {t}"),
        }
    }
}

impl std::error::Error for Error {}
