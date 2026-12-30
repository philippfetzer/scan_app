//! IPP: reads printer and job state, sends jobs.
use crate::{
    CancelToken, Error, Printer, Result,
    http::{self, Failed, Request},
    net::Deadline,
};
use std::time::Duration;

const MAX_REPLY: usize = 256 * 1024;
/// The printer sends about 400 values when asked for everything. The limit keeps a few bytes from taking up lots of memory.
const MAX_VALUES: usize = 4000;
const MAX_NAME: usize = 255;
/// Names and reasons of a real printer are much shorter and fewer
const MAX_TEXT: usize = 128;
const MAX_TEXTS: usize = 32;

pub(crate) mod tag {
    pub const INTEGER: u8 = 0x21;
    pub const ENUM: u8 = 0x23;
    pub const NAME: u8 = 0x42;
    pub const KEYWORD: u8 = 0x44;
    pub const URI: u8 = 0x45;
    pub const CHARSET: u8 = 0x47;
    pub const LANGUAGE: u8 = 0x48;
    pub const MIME_TYPE: u8 = 0x49;
    pub const BOOLEAN: u8 = 0x22;
    pub const COLLECTION: u8 = 0x34;
    pub const COLLECTION_END: u8 = 0x37;
}

#[derive(Debug, PartialEq, Eq)]
pub struct Attribute {
    pub name: String,
    pub tag: u8,
    pub value: Vec<u8>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Reply {
    pub status: u16,
    /// Collections are skipped, nothing needs them.
    pub attributes: Vec<Attribute>,
}

impl Reply {
    fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Attribute> {
        self.attributes.iter().filter(move |a| a.name == name)
    }
    pub fn integers(&self, name: &str) -> Vec<i32> {
        self.all(name)
            .filter_map(|a| Some(i32::from_be_bytes(a.value.as_slice().try_into().ok()?)))
            .collect()
    }
    pub fn integer(&self, name: &str) -> Option<i32> {
        self.integers(name).first().copied()
    }
    /// They end up in logs and notices, so they are short and stay on one line.
    pub fn texts(&self, name: &str) -> Vec<String> {
        self.all(name)
            .take(MAX_TEXTS)
            .map(|a| {
                let text = String::from_utf8_lossy(&a.value);
                text.chars().filter(|c| !c.is_control()).take(MAX_TEXT).collect()
            })
            .collect()
    }
    fn boolean(&self, name: &str) -> Option<bool> {
        self.all(name).next().map(|a| a.value == [1])
    }
}

/// Stops at any invalid length.
pub fn parse(b: &[u8]) -> Result<Reply> {
    fn take<'a>(b: &mut &'a [u8], n: usize) -> Result<&'a [u8]> {
        let (a, rest) = b.split_at_checked(n).ok_or(Error::Malformed("IPP too short"))?;
        *b = rest;
        Ok(a)
    }
    fn n16(b: &mut &[u8]) -> Result<u16> {
        Ok(take(b, 2)?.iter().fold(0, |n, x| n << 8 | u16::from(*x)))
    }
    let mut b = b;
    if !matches!(take(&mut b, 2)?, [1 | 2, _]) {
        return Err(Error::Malformed("IPP version"));
    }
    let status = n16(&mut b)?;
    take(&mut b, 4)?;
    let (mut attributes, mut name, mut depth) = (Vec::new(), String::new(), 0u32);
    loop {
        let tag = take(&mut b, 1)?.first().copied().unwrap_or_default();
        match tag {
            3 => return Ok(Reply { status, attributes }),
            0..16 => {
                name.clear();
                continue;
            }
            _ => {}
        }
        let n = n16(&mut b)?;
        let k = take(&mut b, n.into())?;
        let n = n16(&mut b)?;
        let value = take(&mut b, n.into())?;
        if k.len() > MAX_NAME || attributes.len() >= MAX_VALUES {
            return Err(Error::TooLarge);
        }
        if !k.is_empty() {
            name = String::from_utf8_lossy(k).into_owned();
        }
        match tag {
            tag::COLLECTION => depth += 1,
            tag::COLLECTION_END => depth = depth.saturating_sub(1),
            _ if depth == 0 => attributes.push(Attribute {
                name: name.clone(),
                tag,
                value: value.to_vec(),
            }),
            _ => {}
        }
    }
}

pub(crate) type Field<'a> = (u8, &'a str, &'a [u8]);
/// Marker: all fields after it describe the job, not the request
pub(crate) const JOB_ATTRIBUTES: Field = (2, "", &[]);

fn encode(operation: u16, ip: std::net::Ipv4Addr, more: &[Field]) -> Vec<u8> {
    let mut b = vec![2, 0];
    b.extend(operation.to_be_bytes());
    b.extend([0, 0, 0, 1, 1]);
    let uri = format!("ipp://{ip}/ipp/print");
    let fixed: [Field; 3] = [
        (tag::CHARSET, "attributes-charset", b"utf-8"),
        (tag::LANGUAGE, "attributes-natural-language", b"en"),
        (tag::URI, "printer-uri", uri.as_bytes()),
    ];
    for (tag, name, value) in fixed.iter().chain(more) {
        b.push(*tag);
        if *tag == JOB_ATTRIBUTES.0 {
            continue;
        }
        // All names and values come from this program and are short
        b.extend((name.len() as u16).to_be_bytes());
        b.extend(name.as_bytes());
        b.extend((value.len() as u16).to_be_bytes());
        b.extend(*value);
    }
    b.push(3);
    b
}

pub(crate) fn request(
    printer: &Printer,
    operation: u16,
    more: &[Field],
    before: &Deadline,
    after: &Deadline,
) -> Result<Reply, Failed> {
    request_with(printer, operation, more, &[], &|_| Ok(()), before, after)
}

/// Request with the data of a job, see [`http::send_parts`].
pub(crate) fn request_with(
    printer: &Printer,
    operation: u16,
    more: &[Field],
    data: &[u8],
    passed: &dyn Fn(usize) -> Result<()>,
    before: &Deadline,
    after: &Deadline,
) -> Result<Reply, Failed> {
    let b = encode(operation, printer.ip, more);
    let a = Request {
        method: "POST",
        port: printer.ports.ipps,
        path: "/ipp/print",
        content_type: "application/ipp",
        data: &b,
        limit: MAX_REPLY,
    };
    let r = http::send_parts(printer, &a, data, passed, before, after)?;
    let failed = |error| Failed { error, sent: true };
    if r.head.status != 200 {
        return Err(failed(Error::Rejected(r.head.status)));
    }
    parse(&r.data).map_err(failed)
}

fn attributes(printer: &Printer, fields: &[&str], cancel: &CancelToken) -> Result<Reply> {
    let more: Vec<Field> = fields
        .iter()
        .enumerate()
        .map(|(i, f)| {
            (
                tag::KEYWORD,
                if i == 0 { "requested-attributes" } else { "" },
                f.as_bytes(),
            )
        })
        .collect();
    let deadline = Deadline::new(Duration::from_secs(15), cancel);
    let r = request(printer, 0x000b, &more, &deadline, &deadline)?;
    if r.status >= 0x0100 {
        Err(Error::Rejected(r.status))
    } else {
        Ok(r)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrinterState {
    Idle,
    Busy,
    Stopped,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ink {
    pub name: String,
    /// Estimate by the printer. `None` if it does not report a level.
    pub percent: Option<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub state: PrinterState,
    pub accepts_jobs: bool,
    /// IPP keywords such as `media-empty-error`. Unknown ones are kept.
    pub reasons: Vec<String>,
    pub ink: Vec<Ink>,
    /// Loaded paper as PWG name, for example `iso_a4_210x297mm`
    pub paper: Option<String>,
}

pub fn status(printer: &Printer, cancel: &CancelToken) -> Result<Status> {
    Ok(status_and_operations(printer, cancel)?.0)
}

/// Also returns the numbers of the operations the printer offers.
pub(crate) fn status_and_operations(printer: &Printer, cancel: &CancelToken) -> Result<(Status, Vec<i32>)> {
    let fields = [
        "operations-supported",
        "printer-state",
        "printer-state-reasons",
        "printer-is-accepting-jobs",
        "marker-names",
        "marker-levels",
        "media-ready",
    ];
    let r = attributes(printer, &fields, cancel)?;
    Ok((interpret_status(&r)?, r.integers("operations-supported")))
}

pub fn interpret_status(r: &Reply) -> Result<Status> {
    let state = match r
        .integer("printer-state")
        .ok_or(Error::Malformed("missing printer state"))?
    {
        3 => PrinterState::Idle,
        4 => PrinterState::Busy,
        5 => PrinterState::Stopped,
        _ => PrinterState::Unknown,
    };
    let mut reasons = r.texts("printer-state-reasons");
    reasons.retain(|t| t != "none");
    let (names, levels) = (r.texts("marker-names"), r.integers("marker-levels"));
    // If the lists differ in length, any assignment would be a guess
    let matches = names.len() == levels.len();
    let ink = names
        .into_iter()
        .enumerate()
        .map(|(i, name)| Ink {
            name,
            percent: levels
                .get(i)
                .filter(|_| matches)
                .and_then(|s| u8::try_from(*s).ok())
                .filter(|p| *p <= 100),
        })
        .collect();
    Ok(Status {
        state,
        accepts_jobs: r.boolean("printer-is-accepting-jobs").unwrap_or(true),
        reasons,
        ink,
        paper: r.texts("media-ready").into_iter().next(),
    })
}

/// Model name according to the printer.
pub fn model(printer: &Printer, cancel: &CancelToken) -> Result<String> {
    attributes(printer, &["printer-make-and-model"], cancel)?
        .texts("printer-make-and-model")
        .into_iter()
        .next()
        .ok_or(Error::Malformed("missing model"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobState {
    Waiting,
    Running,
    /// For example because paper is missing
    Stopped,
    Cancelled,
    Failed,
    Done,
    Unknown,
}

impl JobState {
    pub fn is_finished(self) -> bool {
        matches!(self, Self::Cancelled | Self::Failed | Self::Done)
    }
}

pub fn job_state(printer: &Printer, number: i32, cancel: &CancelToken) -> Result<JobState> {
    let more: [Field; 2] = [
        (tag::INTEGER, "job-id", &number.to_be_bytes()),
        (tag::NAME, "requesting-user-name", b"me-scan"),
    ];
    let deadline = Deadline::new(Duration::from_secs(15), cancel);
    let r = request(printer, 0x0009, &more, &deadline, &deadline)?;
    if r.status >= 0x0100 {
        return Err(Error::Rejected(r.status));
    }
    Ok(match r.integer("job-state") {
        // 4 is "held": this is how a printer may report a job that is still being sent
        Some(3 | 4) => JobState::Waiting,
        Some(5) => JobState::Running,
        Some(6) => JobState::Stopped,
        Some(7) => JobState::Cancelled,
        Some(8) => JobState::Failed,
        Some(9) => JobState::Done,
        _ => JobState::Unknown,
    })
}
