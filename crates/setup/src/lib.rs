//! Packing and installing, usable without administrator rights in any folder so that tests can try every step.
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing))]
pub mod archive;
pub mod checks;
pub mod install;
pub mod texts;
pub mod windows_parts;

pub const NAME: &str = "Me.Scan";
pub const PROGRAM: &str = "mescan.exe";
pub const REMOVER: &str = "uninstall.exe";

/// Compares three plain numbers. Anything else counts as neither older nor newer.
pub fn is_older(version: &str, than: &str) -> bool {
    let numbers = |v: &str| -> Option<[u32; 3]> {
        let n: Option<Vec<u32>> = v.split('.').map(|p| p.parse().ok()).collect();
        n?.try_into().ok()
    };
    matches!((numbers(version), numbers(than)), (Some(a), Some(b)) if a < b)
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
