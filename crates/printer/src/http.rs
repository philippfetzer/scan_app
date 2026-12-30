//! Small HTTP client. Follows no redirects and requires the length of a reply to be known:
//! a reply whose end only shows by the connection closing could be truncated without anyone noticing.
use crate::{
    Error, Printer, Result,
    net::Deadline,
    tls::{self, TlsChannel},
};
use std::io::{Read, Write};

const MAX_HEAD: usize = 32 * 1024;
/// Data of a job is sent in pieces of this size, see [`send_parts`]
const PIECE: usize = 32 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub struct Head {
    pub status: u16,
    fields: Vec<(String, String)>,
}

impl Head {
    pub fn field(&self, name: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, w)| w.as_str())
    }

    fn length(&self) -> Result<BodyLength> {
        // A created job counts even if the rest of the reply is unusable: otherwise its address would be lost
        if self.status == 201 {
            return Ok(BodyLength::Fixed(0));
        }
        let mut l = None;
        for (_, w) in self
            .fields
            .iter()
            .filter(|(n, _)| n.eq_ignore_ascii_case("content-length"))
        {
            if w.is_empty() || !w.bytes().all(|b| b.is_ascii_digit()) {
                return Err(Error::Malformed("length"));
            }
            let n: usize = w.parse().map_err(|_| Error::TooLarge)?;
            if l.is_some_and(|old| old != n) {
                return Err(Error::Malformed("conflicting length"));
            }
            l = Some(n);
        }
        match (self.field("transfer-encoding"), l) {
            (Some(t), None) if t.eq_ignore_ascii_case("chunked") => Ok(BodyLength::Chunked),
            (Some(_), _) => Err(Error::Malformed("transfer encoding")),
            (None, Some(n)) => Ok(BodyLength::Fixed(n)),
            (None, None) if matches!(self.status, 204 | 304) => Ok(BodyLength::Fixed(0)),
            // For a rejection only the status counts, its text is not read
            (None, None) if self.status >= 300 => Ok(BodyLength::Fixed(0)),
            (None, None) => Err(Error::Malformed("missing length")),
        }
    }
}

enum BodyLength {
    Fixed(usize),
    Chunked,
}

#[derive(Debug)]
pub struct Reply {
    pub head: Head,
    pub data: Vec<u8>,
}

pub(crate) struct Request<'a> {
    pub method: &'a str,
    pub port: u16,
    pub path: &'a str,
    pub content_type: &'a str,
    pub data: &'a [u8],
    pub limit: usize,
}

/// `sent`: the printer may have received the request. Jobs must not be repeated in that case.
#[derive(Debug)]
pub(crate) struct Failed {
    pub error: Error,
    pub sent: bool,
}

impl From<Failed> for Error {
    fn from(m: Failed) -> Self {
        m.error
    }
}

pub(crate) fn send(printer: &Printer, a: &Request, deadline: &Deadline) -> Result<Reply, Failed> {
    send_with(printer, a, deadline, deadline)
}

/// `before` applies up to the first byte of the request, `after` from then on. This way connecting can be cancelled,
/// but a job that was already started cannot.
pub(crate) fn send_with(printer: &Printer, a: &Request, before: &Deadline, after: &Deadline) -> Result<Reply, Failed> {
    send_parts(printer, a, &[], &|_| Ok(()), before, after)
}

/// Sends `body` right after the data of the request. `passed` is called with the size of every piece that is on its
/// way. It may wait, and an error ends the connection.
pub(crate) fn send_parts(
    printer: &Printer,
    a: &Request,
    body: &[u8],
    passed: &dyn Fn(usize) -> Result<()>,
    before: &Deadline,
    after: &Deadline,
) -> Result<Reply, Failed> {
    let not_sent = |error| Failed { error, sent: false };
    if !a.path.starts_with('/') || a.path.bytes().any(|b| b <= b' ' || b >= 127) {
        return Err(not_sent(Error::Malformed("path")));
    }
    let mut s = tls::connect(printer, a.port, before).map_err(not_sent)?;
    before.check().map_err(not_sent)?;
    s.get_mut().deadline = after.clone();
    // From here on part of the request may have arrived
    exchange(&mut s, printer, a, body, passed, after).map_err(|error| Failed { error, sent: true })
}

fn exchange(
    s: &mut TlsChannel,
    printer: &Printer,
    a: &Request,
    body: &[u8],
    passed: &dyn Fn(usize) -> Result<()>,
    deadline: &Deadline,
) -> Result<Reply> {
    let mut k = format!(
        "{} {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n",
        a.method, a.path, printer.ip
    );
    if a.method == "POST" {
        k += &format!(
            "Content-Type: {}\r\nContent-Length: {}\r\n",
            a.content_type,
            a.data.len() + body.len()
        );
    }
    k += "\r\n";
    let write_error = |_| deadline.classify(Error::ConnectionLost);
    s.write_all(k.as_bytes()).map_err(write_error)?;
    s.write_all(a.data).map_err(write_error)?;
    for piece in body.chunks(PIECE) {
        s.write_all(piece).map_err(write_error)?;
        passed(piece.len())?;
    }
    s.flush().map_err(write_error)?;

    let mut raw = Vec::new();
    let mut buffer = vec![0u8; 32 * 1024];
    let (head, body) = loop {
        if let Some(k) = split_head(&raw)? {
            break k;
        }
        read_more(s, &mut buffer, &mut raw, deadline)?;
    };
    let mut rest = raw.split_off(body);
    let data = match head.length()? {
        BodyLength::Fixed(n) if n > a.limit => return Err(Error::TooLarge),
        BodyLength::Fixed(n) => {
            while rest.len() < n {
                read_more(s, &mut buffer, &mut rest, deadline)?;
            }
            rest.truncate(n);
            rest
        }
        BodyLength::Chunked => {
            let mut st = ChunkDecoder::new(a.limit);
            while !st.feed(&rest)? {
                rest.clear();
                read_more(s, &mut buffer, &mut rest, deadline)?;
            }
            st.data
        }
    };
    Ok(Reply { head, data })
}

/// Appends new bytes. A closed connection is always an error here because the caller still expects data.
fn read_more(s: &mut TlsChannel, buffer: &mut [u8], target: &mut Vec<u8>, deadline: &Deadline) -> Result<()> {
    match s.read(buffer) {
        Ok(0) | Err(_) => Err(deadline.classify(Error::ConnectionLost)),
        Ok(n) => {
            target.extend_from_slice(buffer.get(..n).unwrap_or_default());
            Ok(())
        }
    }
}

/// `None` as long as the end of the head is missing. Otherwise the head and the position where the body starts.
pub fn split_head(raw: &[u8]) -> Result<Option<(Head, usize)>> {
    let Some(i) = raw.windows(4).take(MAX_HEAD).position(|w| w == b"\r\n\r\n") else {
        return if raw.len() > MAX_HEAD {
            Err(Error::TooLarge)
        } else {
            Ok(None)
        };
    };
    let text = String::from_utf8_lossy(raw.get(..i).unwrap_or_default());
    let mut lines = text.split("\r\n");
    let malformed = Error::Malformed("status line");
    let first = lines
        .next()
        .filter(|z| z.starts_with("HTTP/1."))
        .ok_or(malformed.clone())?;
    let status = first
        .split(' ')
        .nth(1)
        .filter(|s| s.len() == 3)
        .and_then(|s| s.parse().ok())
        .filter(|s| (200..600).contains(s))
        .ok_or(malformed)?;
    let fields = lines
        .filter_map(|z| z.split_once(':'))
        .map(|(n, w)| (n.trim().to_owned(), w.trim().to_owned()))
        .collect();
    Ok(Some((Head { status, fields }, i + 4)))
}

/// Reassembles a chunked transfer without reading anything twice.
pub struct ChunkDecoder {
    pub data: Vec<u8>,
    limit: usize,
    /// Started line with a chunk length
    line: Vec<u8>,
    state: State,
}

enum State {
    Length,
    Content(usize),
    /// How many bytes of the line ending after a chunk have been read
    LineEnd(u8),
    Done,
}

impl ChunkDecoder {
    pub fn new(limit: usize) -> Self {
        Self {
            data: Vec::new(),
            limit,
            line: Vec::new(),
            state: State::Length,
        }
    }

    /// `true` as soon as the final chunk has arrived.
    pub fn feed(&mut self, mut d: &[u8]) -> Result<bool> {
        let malformed = Error::Malformed("chunk encoding");
        loop {
            if let State::Done = self.state {
                return Ok(true);
            }
            let Some((&b, after)) = d.split_first() else {
                return Ok(false);
            };
            match self.state {
                State::Length => {
                    d = after;
                    if b != b'\n' {
                        self.line.push(b);
                        if self.line.len() > 256 {
                            return Err(malformed);
                        }
                        continue;
                    }
                    let z = self.line.strip_suffix(b"\r").ok_or(malformed.clone())?;
                    let z = z.split(|b| *b == b';').next().unwrap_or_default().trim_ascii();
                    if z.is_empty() || !z.iter().all(u8::is_ascii_hexdigit) {
                        return Err(malformed);
                    }
                    let n = std::str::from_utf8(z)
                        .ok()
                        .and_then(|z| usize::from_str_radix(z, 16).ok())
                        .ok_or(Error::TooLarge)?;
                    if n > self.limit - self.data.len() {
                        return Err(Error::TooLarge);
                    }
                    self.line.clear();
                    self.state = if n == 0 { State::Done } else { State::Content(n) };
                }
                State::Content(n) => {
                    let (now, after) = d.split_at(n.min(d.len()));
                    self.data.extend_from_slice(now);
                    d = after;
                    let open = n - now.len();
                    self.state = if open == 0 {
                        State::LineEnd(0)
                    } else {
                        State::Content(open)
                    };
                }
                State::LineEnd(k) => {
                    if b != if k == 0 { b'\r' } else { b'\n' } {
                        return Err(malformed);
                    }
                    d = after;
                    self.state = if k == 0 { State::LineEnd(1) } else { State::Length };
                }
                State::Done => return Ok(true),
            }
        }
    }
}
