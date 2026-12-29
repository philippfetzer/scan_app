//! Packing and installing, usable without administrator rights in any folder so that tests can try every step.
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing))]
pub mod archive;
pub mod install;
pub mod texts;
pub mod windows_parts;

pub const NAME: &str = "Me.Scan";
pub const PROGRAM: &str = "mescan.exe";
pub const REMOVER: &str = "uninstall.exe";

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
