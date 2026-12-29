//! Nozzle check using Epson's remote command `NC`, sent as an ordinary print job. Uses one sheet and a little ink.
use crate::{
    CancelToken, Printer, Result,
    ipp::{self, Field, tag},
    printing,
};
use std::time::Duration;

/// Exit packet mode, reset, `REMOTE1`, `NC`, end, `REMOTE1`, `JE`.
/// The cleaning command `CH` is left out on purpose, and a test guards that.
pub const COMMAND: &[u8] = b"\x00\x00\x00\x1b\x01@EJL 1284.4\n@EJL     \n\x1b@\
    \x1b(R\x08\x00\x00REMOTE1NC\x02\x00\x00\x00\x1b\x00\x00\x00\x1b@\
    \x1b(R\x08\x00\x00REMOTE1JE\x01\x00\x00\x1b\x00\x00\x00";

/// Prints the pattern once and returns the job number. Never retries on its own.
/// Afterwards the control panel may still be busy even though the printer reports "idle" on the network.
pub fn print(printer: &Printer, cancel: &CancelToken) -> Result<Option<i32>> {
    printing::check_ready(&ipp::status(printer, cancel)?)?;
    let more: [Field; 3] = [
        (tag::NAME, "requesting-user-name", b"me-scan"),
        (tag::NAME, "job-name", b"Nozzle check"),
        (tag::MIME_TYPE, "document-format", b"application/vnd.epson.escpr"),
    ];
    printing::send_job(printer, &more, COMMAND, Duration::from_secs(30), cancel)
}
