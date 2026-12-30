//! Everything that happens to a page after the scan: sessions, clean-up, text recognition, PDF and images.
//! Knows neither the printer nor the user interface.
#![cfg_attr(
    test,
    allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)
)]

mod active;
mod apartment;
pub mod detect;
pub mod export;
pub mod files;
pub mod guard;
mod hiding;
pub mod imaging;
mod jpeg;
pub mod pdf;
pub mod recognition;
pub mod rendering;
pub mod session;
pub mod time;

use std::fmt;

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// The user interface translates these cases, `Display` is only for logs. No case contains document content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    Image,
    TooLarge,
    DiskFull,
    NoAccess,
    NotFound,
    /// Another window or program is using the file.
    InUse,
    /// Written by a newer version of the app.
    Newer,
    PdfDamaged,
    PasswordNeeded,
    /// Adding pages would take protection away from this PDF.
    Restricted,
    /// PDF/A does not allow passwords.
    PasswordWithArchive,
    /// Windows has no text recognition for this language.
    NoRecognition,
    System(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::System(t) => write!(f, "system: {t}"),
            other => write!(f, "{other:?}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        use std::io::ErrorKind::{NotFound, PermissionDenied, ReadOnlyFilesystem, StorageFull};
        match (e.kind(), e.raw_os_error()) {
            (StorageFull, _) => Self::DiskFull,
            (_, Some(32 | 33)) => Self::InUse,
            (PermissionDenied | ReadOnlyFilesystem, _) => Self::NoAccess,
            (NotFound, _) => Self::NotFound,
            _ => Self::System(e.to_string()),
        }
    }
}

impl From<windows::core::Error> for Error {
    fn from(e: windows::core::Error) -> Self {
        Self::System(e.code().to_string())
    }
}

impl From<image::ImageError> for Error {
    fn from(_: image::ImageError) -> Self {
        Self::Image
    }
}

impl From<lopdf::Error> for Error {
    fn from(e: lopdf::Error) -> Self {
        match e {
            lopdf::Error::IO(e) => e.into(),
            lopdf::Error::InvalidPassword | lopdf::Error::Decryption(_) => Self::PasswordNeeded,
            lopdf::Error::Decompress(lopdf::DecompressError::MemoryLimitExceeded { .. }) => Self::TooLarge,
            _ => Self::PdfDamaged,
        }
    }
}
