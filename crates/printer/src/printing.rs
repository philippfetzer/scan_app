//! Prints pages as PWG raster (PWG 5102.4) at 300 dpi. A job is sent exactly once, never again on its own.
use crate::{
    CancelToken, Error, Printer, Result,
    http::Failed,
    ipp::{self, Field, JobState, PrinterState, Status, tag},
    net::Deadline,
};
use std::{
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    thread::ScopedJoinHandle,
    time::{Duration, Instant},
};

pub const DPI: u32 = 300;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Paper {
    A4,
    Letter,
}

impl Paper {
    /// Pixels at 300 dpi
    pub fn pixels(self) -> (usize, usize) {
        match self {
            Self::A4 => (2480, 3508),
            Self::Letter => (2550, 3300),
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::A4 => "iso_a4_210x297mm",
            Self::Letter => "na_letter_8.5x11in",
        }
    }
    fn points(self) -> (u32, u32) {
        match self {
            Self::A4 => (595, 842),
            Self::Letter => (612, 792),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrintSettings {
    pub paper: Paper,
    pub colour: bool,
    /// Two-sided, turned along the long edge
    pub duplex: bool,
    pub high_quality: bool,
}

/// Collects the pages of one job in compressed form.
pub struct Raster {
    settings: PrintSettings,
    data: Vec<u8>,
    pages: u32,
}

impl Raster {
    pub fn new(settings: PrintSettings) -> Self {
        Self {
            settings,
            data: b"RaS2".to_vec(),
            pages: 0,
        }
    }

    pub fn pages(&self) -> u32 {
        self.pages
    }

    /// Adds one page in RGB, exactly as large as the paper. `total` is the number of pages in the whole job.
    pub fn add(&mut self, rgb: &[u8], total: u32) -> Result<()> {
        let (width, height) = self.settings.paper.pixels();
        if rgb.len() != width * height * 3 {
            return Err(Error::ImageMismatch);
        }
        // Bound memory even for photographic jobs that do not compress well.
        if self.data.len() + 1796 + height * (width * 4 + 1) > 512 * 1024 * 1024 {
            return Err(Error::TooLarge);
        }
        // The printer wants the back of a sheet turned by 180 degrees
        let back = self.settings.duplex && self.pages % 2 == 1;
        let channels = if self.settings.colour { 3 } else { 1 };
        self.header(back, total);
        let mut previous: Vec<u8> = Vec::new();
        let mut repeated = 0u8;
        let mut line = Vec::with_capacity(width * channels);
        for y in 0..height {
            let row = if back { height - 1 - y } else { y };
            let row = rgb.get(row * width * 3..(row + 1) * width * 3).unwrap_or_default();
            line.clear();
            let mut push = |p: &[u8; 3]| {
                if channels == 3 {
                    line.extend(p);
                } else {
                    let [r, g, b] = p.map(u32::from);
                    line.push(((r * 299 + g * 587 + b * 114) / 1000) as u8);
                }
            };
            let pixels = row.as_chunks::<3>().0;
            if back {
                pixels.iter().rev().for_each(&mut push);
            } else {
                pixels.iter().for_each(&mut push);
            }
            if y > 0 && line == previous && repeated < 255 {
                repeated += 1;
                continue;
            }
            if y > 0 {
                self.data.push(repeated);
                pack(&previous, channels, &mut self.data);
            }
            repeated = 0;
            previous.clone_from(&line);
        }
        self.data.push(repeated);
        pack(&previous, channels, &mut self.data);
        self.pages += 1;
        Ok(())
    }

    fn header(&mut self, back: bool, total: u32) {
        let s = self.settings;
        let mut h = vec![0u8; 1796];
        let mut put = |at: usize, d: &[u8]| {
            if let Some(t) = h.get_mut(at..at + d.len()) {
                t.copy_from_slice(d);
            }
        };
        put(0, b"PwgRaster");
        put(128, b"stationery");
        put(1732, s.paper.name().as_bytes());
        let (width, height) = s.paper.pixels();
        let (point_width, point_height) = s.paper.points();
        let channels = if s.colour { 3u32 } else { 1 };
        let turned = if back { -1i32 as u32 } else { 1 };
        for (at, n) in [
            (272, u32::from(s.duplex)),
            (276, DPI),
            (280, DPI),
            (340, 1),
            (352, point_width),
            (356, point_height),
            (372, width as u32),
            (376, height as u32),
            (384, 8),
            (388, 8 * channels),
            (392, width as u32 * channels),
            // sRGB or grey with gamma 2.2
            (400, if s.colour { 19 } else { 18 }),
            (420, channels),
            (452, total),
            (456, turned),
            (460, turned),
            (480, 0xff_ffff),
            (484, if s.high_quality { 5 } else { 4 }),
        ] {
            put(at, &n.to_be_bytes());
        }
        self.data.extend(h);
    }
}

/// One line in PackBits, counted in whole pixels
fn pack(line: &[u8], channels: usize, out: &mut Vec<u8>) {
    let pixel = |i: usize| line.get(i * channels..(i + 1) * channels);
    let count = line.len() / channels;
    let mut i = 0;
    while i < count {
        let mut n = 1;
        while n < 128 && i + n < count && pixel(i + n) == pixel(i) {
            n += 1;
        }
        if n == 1 {
            while n < 128 && i + n < count && (i + n + 1 == count || pixel(i + n) != pixel(i + n + 1)) {
                n += 1;
            }
            out.push(if n == 1 { 0 } else { (257 - n) as u8 });
            out.extend(line.get(i * channels..(i + n) * channels).unwrap_or_default());
        } else {
            out.push((n - 1) as u8);
            out.extend(pixel(i).unwrap_or_default());
        }
        i += n;
    }
}

/// Refuses if the printer has no paper or cannot print right now.
pub fn check_ready(s: &Status) -> Result<()> {
    // Without paper the printer still reports "idle" and only adds the hint `media-empty-report`
    if let Some(r) = s
        .reasons
        .iter()
        .find(|r| r.starts_with("media-empty") || r.starts_with("media-needed"))
    {
        return Err(Error::PrinterReports(vec![r.clone()]));
    }
    if s.state != PrinterState::Idle || !s.accepts_jobs {
        // Hints such as low ink do not stop the printer and therefore explain nothing
        let serious: Vec<String> = s
            .reasons
            .iter()
            .filter(|r| !r.ends_with("-report") && !r.ends_with("-warning"))
            .cloned()
            .collect();
        return Err(if serious.is_empty() {
            Error::Busy
        } else {
            Error::PrinterReports(serious)
        });
    }
    Ok(())
}

/// Sends a small job in one piece. Only connecting can be cancelled.
pub(crate) fn send_job(
    printer: &Printer,
    more: &[Field],
    data: &[u8],
    limit: Duration,
    cancel: &CancelToken,
) -> Result<Option<i32>> {
    // No cancelling after the first byte: a half-sent job would leave an unclear state
    match ipp::request_with(
        printer,
        PRINT_JOB,
        more,
        data,
        &|_| Ok(()),
        &Deadline::new(SHORT, cancel),
        &Deadline::fixed(limit),
    ) {
        Ok(r) if r.status < 0x0100 => job_number(&r).map(Some).ok_or(Error::ReplyLost),
        Ok(r) => Err(refusal(r.status)),
        Err(m) => Err(match m.error {
            f @ Error::Rejected(_) => f,
            _ if m.sent => Error::ReplyLost,
            f => f,
        }),
    }
}

fn job_number(r: &ipp::Reply) -> Option<i32> {
    r.integer("job-id").filter(|n| *n > 0)
}

fn refusal(status: u16) -> Error {
    match status {
        // Not accepting jobs, busy
        0x0506 | 0x0507 => Error::Busy,
        s => Error::Rejected(s),
    }
}

const PRINT_JOB: u16 = 0x0002;
const CREATE_JOB: u16 = 0x0005;
const SEND_DOCUMENT: u16 = 0x0006;
const CANCEL_JOB: u16 = 0x0008;
const SHORT: Duration = Duration::from_secs(15);

/// Only the tests shorten these times.
#[derive(Clone, Copy, Debug)]
pub struct Timeouts {
    /// Pause between two questions about the job
    pub poll: Duration,
    /// Without progress for this long, the printer itself is asked whether it needs help
    pub stall: Duration,
    /// Sending may stand still this long. The printer takes data only as fast as it prints, and a page can take minutes.
    pub silence: Duration,
    /// The same while the printer waits for paper or help
    pub blocked: Duration,
    /// How long the printer may stay unreachable while a complete job is printing
    pub lost: Duration,
    /// How long to wait until the printer confirms that a job was cancelled
    pub cancel: Duration,
    /// How long the printer may stay busy after our previous copy
    pub idle: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            poll: Duration::from_secs(2),
            stall: Duration::from_secs(20),
            silence: Duration::from_secs(15 * 60),
            blocked: Duration::from_secs(4 * 3600),
            lost: Duration::from_secs(60),
            cancel: Duration::from_secs(20),
            idle: Duration::from_secs(30),
        }
    }
}

/// What the caller contributes while a job is printing.
pub struct PrintContext<'a> {
    pub cancel: CancelToken,
    /// One of our own jobs ended just before, so the printer may still be busy for a moment.
    pub follows: bool,
    pub state: &'a mut dyn FnMut(JobState),
    pub timeouts: Timeouts,
}

/// Prints one job and waits for its end, which is `Done`, `Cancelled` or `Failed`.
///
/// [`Error::Unreachable`] and [`Error::UnknownCertificate`] mean that nothing was printed, so the caller may try again.
/// After [`Error::ReplyLost`] the job may be printing anyway. All other errors mean that it was refused.
pub fn print(printer: &Printer, raster: &Raster, ctx: &mut PrintContext) -> Result<JobState> {
    let operations = wait_until_ready(printer, ctx)?;
    let s = raster.settings;
    let quality = if s.high_quality { 5i32 } else { 4 }.to_be_bytes();
    // No document names on the network
    let names: [Field; 2] = [
        (tag::NAME, "requesting-user-name", b"me-scan"),
        (tag::NAME, "job-name", b"Me.Scan"),
    ];
    let format: Field = (tag::MIME_TYPE, "document-format", b"image/pwg-raster");
    let settings: [Field; 5] = [
        ipp::JOB_ATTRIBUTES,
        (tag::KEYWORD, "media", s.paper.name().as_bytes()),
        (
            tag::KEYWORD,
            "sides",
            if s.duplex { b"two-sided-long-edge" } else { b"one-sided" },
        ),
        (tag::ENUM, "print-quality", &quality),
        (
            tag::KEYWORD,
            "print-color-mode",
            if s.colour { b"color" } else { b"monochrome" },
        ),
    ];
    let offered = |o: u16| operations.contains(&o.into());
    if offered(CREATE_JOB)
        && offered(SEND_DOCUMENT)
        && offered(CANCEL_JOB)
        && let Some(number) = create_job(printer, &[&names[..], &settings].concat(), &ctx.cancel)?
    {
        let id = number.to_be_bytes();
        let more: [Field; 4] = [
            (tag::INTEGER, "job-id", &id),
            (tag::NAME, "requesting-user-name", b"me-scan"),
            format,
            (tag::BOOLEAN, "last-document", &[1]),
        ];
        return deliver(printer, SEND_DOCUMENT, &more, &raster.data, Some(number), ctx);
    }
    let more = [&names[..], &[format], &settings].concat();
    deliver(printer, PRINT_JOB, &more, &raster.data, None, ctx)
}

/// Returns the operations the printer offers.
fn wait_until_ready(printer: &Printer, ctx: &PrintContext) -> Result<Vec<i32>> {
    let patience = Deadline::new(
        if ctx.follows { ctx.timeouts.idle } else { Duration::ZERO },
        &ctx.cancel,
    );
    loop {
        let (status, operations) = ipp::status_and_operations(printer, &ctx.cancel)?;
        match check_ready(&status) {
            Ok(()) => return Ok(operations),
            Err(Error::Busy) if patience.check().is_ok() => {
                if patience.sleep(ctx.timeouts.poll) == Err(Error::Cancelled) {
                    return Err(Error::Cancelled);
                }
            }
            Err(e) => return Err(e),
        }
    }
}

/// An empty job, so its number is known before the first page is on its way. `None` if the printer clearly refuses it.
fn create_job(printer: &Printer, more: &[Field], cancel: &CancelToken) -> Result<Option<i32>> {
    match ipp::request(
        printer,
        CREATE_JOB,
        more,
        &Deadline::new(SHORT, cancel),
        &Deadline::fixed(SHORT),
    ) {
        Ok(r) if r.status < 0x0100 => job_number(&r).map(Some).ok_or(Error::Malformed("job number")),
        Ok(r) => match refusal(r.status) {
            Error::Rejected(s) if s >= 0x0400 => Ok(None),
            e => Err(e),
        },
        // Nothing gets printed without data. The printer drops an empty job by itself after two minutes.
        Err(m) => Err(match m.error {
            Error::Rejected(s) => Error::Rejected(s),
            _ if m.sent => Error::ConnectionLost,
            e => e,
        }),
    }
}

/// Shared by the thread that sends and the one that watches the job
#[derive(Default)]
struct Sending {
    bytes: AtomicUsize,
    /// No new data while the printer is asked to cancel
    paused: AtomicBool,
    /// Closes the connection
    stop: CancelToken,
}

impl Sending {
    fn passed(&self, n: usize) -> Result<()> {
        self.bytes.fetch_add(n, Ordering::SeqCst);
        while self.paused.load(Ordering::SeqCst) && !self.stop.is_cancelled() {
            std::thread::sleep(Duration::from_millis(20));
        }
        if self.stop.is_cancelled() {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }
}

/// Without this, a panic while watching would wait forever for the end of the sending thread.
struct StopAtEnd<'a>(&'a Sending);

impl Drop for StopAtEnd<'_> {
    fn drop(&mut self) {
        self.0.stop.cancel();
    }
}

/// Sends the data of a job once and watches the job until it ends. `number` is known for a job that already exists.
fn deliver(
    printer: &Printer,
    operation: u16,
    more: &[Field],
    data: &[u8],
    number: Option<i32>,
    ctx: &mut PrintContext,
) -> Result<JobState> {
    let sending = Sending::default();
    std::thread::scope(|scope| {
        let _stop = StopAtEnd(&sending);
        let sender = std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn_scoped(scope, || {
                send(printer, operation, more, data, number.is_some(), &sending)
            });
        match sender {
            Ok(sender) => watch(printer, sender, data.len(), number, &sending, ctx),
            Err(e) => {
                if let Some(n) = number {
                    let _ = cancel_job(printer, n, ctx.timeouts.cancel);
                }
                Err(Error::System(e.to_string()))
            }
        }
    })
}

fn send(
    printer: &Printer,
    operation: u16,
    more: &[Field],
    data: &[u8],
    exists: bool,
    sending: &Sending,
) -> Result<ipp::Reply, Failed> {
    // `watch` decides when to give up. This limit only exists because every deadline needs one.
    let after = Deadline::new(Duration::from_secs(30 * 24 * 3600), &sending.stop);
    let mut attempt = 0;
    loop {
        let before = Deadline::new(SHORT, &sending.stop);
        let r = ipp::request_with(printer, operation, more, data, &|n| sending.passed(n), &before, &after);
        attempt += 1;
        match r {
            // The job exists already and waits for its data, so a short network drop need not end it
            Err(m) if exists && !m.sent && m.error == Error::Unreachable && attempt < 4 => {
                let pause = Deadline::new(SHORT, &sending.stop).sleep(Duration::from_secs(1));
                pause.map_err(|error| Failed { error, sent: false })?;
            }
            r => return r,
        }
    }
}

type Sender<'s> = ScopedJoinHandle<'s, Result<ipp::Reply, Failed>>;

fn finish(sender: Sender) -> Result<ipp::Reply, Failed> {
    sender.join().unwrap_or(Err(Failed {
        error: Error::System("sending".into()),
        sent: true,
    }))
}

fn watch(
    printer: &Printer,
    sender: Sender,
    size: usize,
    mut number: Option<i32>,
    sending: &Sending,
    ctx: &mut PrintContext,
) -> Result<JobState> {
    let times = ctx.timeouts;
    let mut sender = Some(sender);
    // Ends a job whose data did not arrive completely. It must neither stay open nor print the rest later.
    let give_up = |number: Option<i32>| match number {
        Some(n) => cancel_job(printer, n, times.cancel).map(|_| JobState::Failed),
        // Closing the connection is all that can be done
        None => Err(Error::ReplyLost),
    };
    let (mut bytes, mut state, mut blocked) = (0, JobState::Waiting, false);
    let (mut progress, mut asked, mut answered) = (Instant::now(), Instant::now(), Instant::now());
    (ctx.state)(state);
    loop {
        if let Some(s) = sender.take_if(|s| s.is_finished()) {
            let complete = sending.bytes.load(Ordering::SeqCst) == size;
            match finish(s) {
                Ok(r) if r.status < 0x0100 => {
                    number = number.or(job_number(&r));
                    if number.is_none() {
                        return Err(Error::ReplyLost);
                    }
                }
                Ok(r) => {
                    if let Some(n) = number {
                        let _ = cancel_job(printer, n, times.cancel);
                    }
                    return Err(refusal(r.status));
                }
                // Only the reply is missing. The state of the job tells what happened.
                Err(m) if number.is_some() && complete && m.sent => {}
                Err(m) if !m.sent || matches!(m.error, Error::Rejected(_)) => {
                    if let Some(n) = number {
                        let _ = cancel_job(printer, n, times.cancel);
                    }
                    return Err(m.error);
                }
                Err(_) => return give_up(number),
            }
            answered = Instant::now();
        }
        let complete = sending.bytes.load(Ordering::SeqCst) == size;
        if ctx.cancel.is_cancelled() {
            return cancel_running(printer, sender, number, sending, times.cancel);
        }

        let now = sending.bytes.load(Ordering::SeqCst);
        let mut moved = now != bytes;
        bytes = now;
        let new = match number {
            Some(n) => ipp::job_state(printer, n, &ctx.cancel),
            // Without a number only the printer can be asked
            None if bytes > 0 => Ok(JobState::Running),
            None => Ok(JobState::Waiting),
        };
        match new {
            // Cancelled at the panel or given up by the printer. It cannot be done before it has all the data.
            Ok(s @ (JobState::Cancelled | JobState::Failed)) => return Ok(s),
            Ok(JobState::Done) if complete => return Ok(JobState::Done),
            Ok(JobState::Done | JobState::Unknown) | Err(_) => {}
            Ok(s) => {
                answered = Instant::now();
                moved |= s != state;
                state = s;
            }
        }
        if ctx.cancel.is_cancelled() {
            continue;
        }
        if moved {
            (progress, answered, blocked) = (Instant::now(), Instant::now(), false);
        } else if progress.elapsed() >= times.stall && asked.elapsed() >= times.stall {
            // Without paper this printer still reports the job as if it was printing
            let help = ipp::status(printer, &ctx.cancel).map(|s| needs_help(&s));
            asked = Instant::now();
            if let Ok(help) = help
                && help != blocked
            {
                (progress, blocked) = (Instant::now(), help);
            }
        }
        let limit = if blocked || state == JobState::Stopped {
            times.blocked
        } else {
            times.silence
        };
        if sender.is_some() && (number.is_none() || !complete) && progress.elapsed() > limit {
            sending.stop.cancel();
            return give_up(number);
        }
        if (sender.is_none() || complete && number.is_some()) && answered.elapsed() > times.lost {
            // The job runs on without us. Never send it again on our own.
            return Err(Error::ReplyLost);
        }
        (ctx.state)(if blocked { JobState::Stopped } else { state });

        let pause = Instant::now();
        while pause.elapsed() < times.poll
            && !ctx.cancel.is_cancelled()
            && sender.as_ref().is_none_or(|s| !s.is_finished())
        {
            std::thread::sleep(Duration::from_millis(50).min(times.poll));
        }
    }
}

/// The user cancelled. The printer hears about it before the connection with the data ends, so that it does not
/// mistake the end of the connection for a fault.
fn cancel_running(
    printer: &Printer,
    sender: Option<Sender>,
    number: Option<i32>,
    sending: &Sending,
    limit: Duration,
) -> Result<JobState> {
    sending.paused.store(true, Ordering::SeqCst);
    let accepted = number.is_some_and(|n| request_cancel(printer, n, Duration::from_secs(5).min(limit)).is_ok());
    sending.stop.cancel();
    let reply = sender.map(finish);
    let number = match (number, reply) {
        (Some(n), _) => n,
        (None, Some(Err(m))) if !m.sent => return Err(Error::Cancelled),
        // The reply arrived at the last moment
        (None, Some(Ok(r))) => job_number(&r).ok_or(Error::ReplyLost)?,
        (None, _) => return Err(Error::ReplyLost),
    };
    Ok(match wait_for_cancel(printer, number, limit, accepted)? {
        // The printer may call a job without its remaining data a failure
        JobState::Failed => JobState::Cancelled,
        s => s,
    })
}

fn needs_help(s: &Status) -> bool {
    let help = [
        "media-empty",
        "media-needed",
        "media-jam",
        "cover-open",
        "door-open",
        "interlock-open",
        "marker-supply-empty",
    ];
    s.state == PrinterState::Stopped || s.reasons.iter().any(|r| help.iter().any(|h| r.starts_with(h)))
}

fn request_cancel(printer: &Printer, number: i32, limit: Duration) -> Result<()> {
    let id = number.to_be_bytes();
    let more: [Field; 2] = [
        (tag::INTEGER, "job-id", &id),
        (tag::NAME, "requesting-user-name", b"me-scan"),
    ];
    let deadline = Deadline::fixed(limit);
    match ipp::request(printer, CANCEL_JOB, &more, &deadline, &deadline)? {
        r if r.status < 0x0100 => Ok(()),
        r => Err(Error::Rejected(r.status)),
    }
}

/// Cancels a job and waits until it has ended. Success means that the printer confirmed the end, not just that it
/// received the request: the result is `Cancelled`, or `Failed` or `Done` if the job ended by itself before.
/// Without that confirmation the error is [`Error::ReplyLost`].
pub fn cancel_job(printer: &Printer, number: i32, limit: Duration) -> Result<JobState> {
    wait_for_cancel(printer, number, limit, false)
}

fn wait_for_cancel(printer: &Printer, number: i32, limit: Duration, mut accepted: bool) -> Result<JobState> {
    let start = Instant::now();
    // Even with little time left every question gets a fair chance
    let rest = || {
        limit
            .saturating_sub(start.elapsed())
            .clamp(Duration::from_secs(2), SHORT)
    };
    loop {
        // A refusal is also the answer for a job that has ended, or that ends after the current page
        accepted = accepted || request_cancel(printer, number, rest()).is_ok();
        // Not the token of the job, because that one is already cancelled
        match ipp::job_state(printer, number, &CancelToken::new()) {
            Ok(s) if s.is_finished() => return Ok(s),
            _ if start.elapsed() >= limit => return Err(Error::ReplyLost),
            _ => std::thread::sleep(Duration::from_millis(500).min(limit / 10)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unpack(d: &[u8], width: usize, height: usize, channels: usize) -> Vec<u8> {
        let (mut i, mut out) = (0, Vec::new());
        while out.len() < width * height * channels {
            let repeat = d[i] as usize + 1;
            i += 1;
            let mut line = Vec::new();
            while line.len() < width * channels {
                let n = d[i] as usize;
                i += 1;
                if n < 128 {
                    for _ in 0..=n {
                        line.extend(&d[i..i + channels]);
                    }
                    i += channels;
                } else {
                    line.extend(&d[i..i + (257 - n) * channels]);
                    i += (257 - n) * channels;
                }
            }
            (0..repeat).for_each(|_| out.extend(&line));
        }
        assert_eq!(i, d.len());
        out
    }

    #[test]
    fn raster_is_lossless_and_turns_the_back() {
        let settings = PrintSettings {
            paper: Paper::A4,
            colour: true,
            duplex: true,
            high_quality: false,
        };
        let (w, h) = Paper::A4.pixels();
        let page: Vec<u8> = (0..w * h * 3)
            .map(|i| {
                if (i / 3 / w) % 40 < 20 {
                    255
                } else {
                    (i / 7 % 251) as u8
                }
            })
            .collect();
        for back in [false, true] {
            let mut r = Raster::new(settings);
            r.pages = u32::from(back);
            r.add(&page, 2).unwrap();
            let got = unpack(&r.data[4 + 1796..], w, h, 3);
            let mut want = page.clone();
            if back {
                want.reverse();
                want.as_chunks_mut::<3>().0.iter_mut().for_each(|p| p.reverse());
            }
            assert!(got == want, "{back}");
        }
        assert_eq!(Raster::new(settings).add(&page[3..], 1), Err(Error::ImageMismatch));
    }
}
