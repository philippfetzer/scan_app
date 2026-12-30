//! Scanning over eSCL. Every job gets closed, every image is fully checked before it is handed over.
//!
//! This crate always delivers JPEG. The app creates PDFs itself from the checked image.
use crate::{
    CancelToken, Error, Printer, Result, epson,
    http::{self, Failed, Request},
    jpeg,
    net::Deadline,
    xml,
};
use std::time::{Duration, Instant};

const SHORT: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolution {
    Dpi100,
    Dpi200,
    Dpi300,
    Dpi600,
    Dpi1200,
}

impl Resolution {
    pub fn dpi(self) -> u32 {
        match self {
            Self::Dpi100 => 100,
            Self::Dpi200 => 200,
            Self::Dpi300 => 300,
            Self::Dpi600 => 600,
            Self::Dpi1200 => 1200,
        }
    }
    /// About three and a half times the measured duration (20, 105 and 171 seconds).
    fn deadline(self) -> Duration {
        Duration::from_secs(match self {
            Self::Dpi100 | Self::Dpi200 | Self::Dpi300 => 120,
            Self::Dpi600 => 360,
            Self::Dpi1200 => 600,
        })
    }
}

/// Area in 1/300 inch, measured from the corner of the glass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Area {
    pub const A4: Self = Self {
        x: 0,
        y: 0,
        width: 2480,
        height: 3508,
    };
    pub const LETTER: Self = Self {
        x: 0,
        y: 0,
        width: 2550,
        height: 3300,
    };
    /// Glass of the ET-2950 according to `ScannerCapabilities`
    const GLASS: (u32, u32) = (2550, 3510);
    const MIN_SIZE: u32 = 96;

    fn fits(&self) -> bool {
        self.width >= Self::MIN_SIZE
            && self.height >= Self::MIN_SIZE
            && self.x.checked_add(self.width).is_some_and(|n| n <= Self::GLASS.0)
            && self.y.checked_add(self.height).is_some_and(|n| n <= Self::GLASS.1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScanSettings {
    pub resolution: Resolution,
    pub colour: bool,
    pub area: Area,
}

impl ScanSettings {
    fn pixel(&self) -> (usize, usize) {
        let p = |n: u32| (n * self.resolution.dpi() / 300) as usize;
        (p(self.area.width), p(self.area.height))
    }

    fn xml(&self) -> String {
        let Area { x, y, width, height } = self.area;
        let (d, c) = (self.resolution.dpi(), if self.colour { "RGB24" } else { "Grayscale8" });
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><scan:ScanSettings xmlns:scan="http://schemas.hp.com/imaging/escl/2011/05/03" xmlns:pwg="http://www.pwg.org/schemas/2010/12/sm"><pwg:Version>2.0</pwg:Version><scan:Intent>Document</scan:Intent><pwg:ScanRegions><pwg:ScanRegion><pwg:ContentRegionUnits>escl:ThreeHundredthsOfInches</pwg:ContentRegionUnits><pwg:Height>{height}</pwg:Height><pwg:Width>{width}</pwg:Width><pwg:XOffset>{x}</pwg:XOffset><pwg:YOffset>{y}</pwg:YOffset></pwg:ScanRegion></pwg:ScanRegions><pwg:InputSource>Platen</pwg:InputSource><scan:ColorMode>{c}</scan:ColorMode><scan:XResolution>{d}</scan:XResolution><scan:YResolution>{d}</scan:YResolution><pwg:DocumentFormat>image/jpeg</pwg:DocumentFormat><scan:DocumentFormatExt>image/jpeg</scan:DocumentFormatExt></scan:ScanSettings>"#
        )
    }
}

/// Address of one of our own jobs. The app stores it so that it can close the job after a crash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Job(String);

impl Job {
    /// Takes only the path, never host or port. This also applies to stored addresses read from disk.
    pub fn parse(location: &str) -> Result<Self> {
        let malformed = Error::Malformed("job address");
        let p = match location.split_once("://") {
            Some((_, r)) => r.find('/').and_then(|i| r.get(i..)).ok_or(malformed.clone())?,
            None => location,
        };
        let name = p
            .trim_end_matches('/')
            .strip_prefix("/eSCL/ScanJobs/")
            .ok_or(malformed.clone())?;
        if name.is_empty()
            || name.len() > 128
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(malformed);
        }
        Ok(Self(format!("/eSCL/ScanJobs/{name}")))
    }
    pub fn path(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// The scanner is still busy. Waits for up to 60 seconds.
    Waiting,
    Scanning,
    Checking,
}

/// Only the tests shorten these times.
#[derive(Clone, Copy, Debug)]
pub struct Timeouts {
    /// How long to wait while the scanner is busy.
    pub busy: Duration,
    /// Deadline for the image. Depends on the resolution if not set.
    pub image: Option<Duration>,
    /// How long the printer may be unreachable while it scans, for example because Wi-Fi drops out.
    pub away: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            busy: Duration::from_secs(60),
            image: None,
            away: Duration::from_secs(30),
        }
    }
}

/// What the caller contributes during a scan.
pub struct ScanContext<'a> {
    /// The scan follows a button press, see [`epson`].
    pub after_push: bool,
    pub cancel: CancelToken,
    /// Called right after the job was accepted, before the image is fetched. An error here closes the job again.
    ///
    /// The app may only forget the job after [`Scan::closed`] or a successful [`close_job`].
    /// If the scan ends with an error, that error does not say whether closing worked.
    pub remember: &'a mut dyn FnMut(&Job) -> Result<(), String>,
    pub phase: &'a mut dyn FnMut(Phase),
    pub timeouts: Timeouts,
}

#[derive(Debug)]
pub struct Scan {
    pub jpeg: Vec<u8>,
    pub width: usize,
    pub height: usize,
    pub job: Job,
    /// `false`: the job could not be closed and must stay remembered, see [`close_job`].
    pub closed: bool,
}

/// Scans one page.
///
/// `Ok` always means a complete and checked page, even if the caller cancelled at the very end, when the image was
/// already here. A caller that sees its token cancelled together with `Ok` decides what happens to the page.
/// [`Error::Cancelled`] means that there is no page.
///
/// [`Error::Unreachable`] and [`Error::UnknownCertificate`] mean that no job was created, so the caller may repeat the
/// scan. After any other error a page may already have been scanned.
pub fn scan(printer: &Printer, settings: &ScanSettings, ctx: &mut ScanContext) -> Result<Scan> {
    if !settings.area.fits() {
        return Err(Error::System("area is not on the glass".into()));
    }
    if ctx.after_push {
        // If the fast way fails, the slow one remains: wait until the printer frees itself
        if let Err(f @ (Error::Cancelled | Error::UnknownCertificate { .. })) = epson::release(printer, &ctx.cancel) {
            return Err(f);
        }
    }
    let job = create_job(printer, settings, ctx)?;
    let open = CloseGuard {
        printer,
        job: Some(&job),
    };
    (ctx.remember)(&job).map_err(Error::System)?;
    (ctx.phase)(Phase::Scanning);
    let jpeg = fetch_image(
        printer,
        settings,
        &job,
        &Deadline::new(
            ctx.timeouts.image.unwrap_or(settings.resolution.deadline()),
            &ctx.cancel,
        ),
        ctx.timeouts.away,
    )?;
    let closed = open.close();
    (ctx.phase)(Phase::Checking);
    let (b, h) = settings.pixel();
    let (width, height) = jpeg::check(&jpeg, b, h)?;
    Ok(Scan {
        jpeg,
        width,
        height,
        job,
        closed,
    })
}

fn create_job(printer: &Printer, settings: &ScanSettings, ctx: &mut ScanContext) -> Result<Job> {
    let xml = settings.xml();
    let a = Request {
        method: "POST",
        port: printer.ports.https,
        path: "/eSCL/ScanJobs",
        content_type: "text/xml",
        data: xml.as_bytes(),
        limit: 64 * 1024,
    };
    let busy = Deadline::new(ctx.timeouts.busy, &ctx.cancel);
    loop {
        busy.check()
            .map_err(|f| if f == Error::Timeout { Error::Busy } else { f })?;
        // No cancelling after the first byte: it would leave a job behind whose address nobody knows.
        let r = match http::send_with(printer, &a, &Deadline::new(SHORT, &ctx.cancel), &Deadline::fixed(SHORT)) {
            Ok(r) => r,
            Err(m) if m.sent => return Err(Error::ReplyLost),
            Err(m) => return Err(m.error),
        };
        match r.head.status {
            201 => {
                let job = r
                    .head
                    .field("location")
                    .and_then(|o| Job::parse(o).ok())
                    .ok_or(Error::ReplyLost)?;
                if ctx.cancel.is_cancelled() {
                    drop(CloseGuard {
                        printer,
                        job: Some(&job),
                    });
                    return Err(Error::Cancelled);
                }
                return Ok(job);
            }
            409 | 503 => {
                (ctx.phase)(Phase::Waiting);
                let _ = busy.sleep(Duration::from_millis(500));
            }
            s => return Err(Error::Rejected(s)),
        }
    }
}

fn fetch_image(
    printer: &Printer,
    settings: &ScanSettings,
    job: &Job,
    deadline: &Deadline,
    away: Duration,
) -> Result<Vec<u8>> {
    let (b, h) = settings.pixel();
    let path = format!("{}/NextDocument", job.path());
    // This scanner never produces a JPEG with more than two bytes per pixel
    let a = Request {
        method: "GET",
        port: printer.ports.https,
        path: &path,
        content_type: "",
        data: &[],
        limit: b * h * 2 + (1 << 20),
    };
    let mut answered = Instant::now();
    loop {
        let r = match http::send(printer, &a, deadline) {
            // The printer keeps the job, so only this request is repeated. Its errors must not leave this function:
            // they would tell the caller that there is no job yet.
            Err(Failed {
                error: Error::Unreachable | Error::UnknownCertificate { .. },
                ..
            }) => {
                deadline.check()?;
                if answered.elapsed() >= away {
                    return Err(Error::ConnectionLost);
                }
                deadline.sleep(Duration::from_millis(700))?;
                continue;
            }
            r => r?,
        };
        answered = Instant::now();
        match r.head.status {
            200 => return Ok(r.data),
            503 => deadline.sleep(Duration::from_millis(700))?,
            // Cancelled at the control panel or dropped by the printer
            404 | 410 => return Err(Error::ImageIncomplete),
            s => return Err(Error::Rejected(s)),
        }
    }
}

/// Closes the job on every way out of the scan, including errors, cancelling and panics.
struct CloseGuard<'a> {
    printer: &'a Printer,
    job: Option<&'a Job>,
}

impl CloseGuard<'_> {
    fn close(mut self) -> bool {
        self.job.take().is_none_or(|a| close_job(self.printer, a).is_ok())
    }
}

impl Drop for CloseGuard<'_> {
    fn drop(&mut self) {
        if let Some(a) = self.job.take() {
            let _ = close_job(self.printer, a);
        }
    }
}

/// Closes one of our own jobs, trying up to three times within 10 seconds in total. A job that already ended counts as closed.
pub fn close_job(printer: &Printer, job: &Job) -> Result<()> {
    let a = Request {
        method: "DELETE",
        port: printer.ports.https,
        path: job.path(),
        content_type: "",
        data: &[],
        limit: 64 * 1024,
    };
    let mut last = Error::Unreachable;
    let overall = Deadline::fixed(Duration::from_secs(10));
    for pause in [0, 300, 1000] {
        if overall.sleep(Duration::from_millis(pause)).is_err() {
            break;
        }
        last = match http::send(
            printer,
            &a,
            &Deadline::fixed(overall.rest().min(Duration::from_secs(5))),
        ) {
            Ok(r) if matches!(r.head.status, 200..=299 | 404 | 410) => return Ok(()),
            Ok(r) => Error::Rejected(r.head.status),
            Err(m) => m.error,
        };
        if matches!(last, Error::UnknownCertificate { .. }) {
            break;
        }
    }
    Err(last)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScannerStatus {
    pub idle: bool,
    /// Running and recently finished jobs, including those of other devices
    pub jobs: Vec<JobEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobEntry {
    pub job: Job,
    pub running: bool,
}

pub fn status(printer: &Printer, cancel: &CancelToken) -> Result<ScannerStatus> {
    interpret_status(&get(printer, "/eSCL/ScannerStatus", cancel)?)
}

pub fn interpret_status(data: &[u8]) -> Result<ScannerStatus> {
    let x = xml::parse(data)?;
    let s = x.child("ScannerStatus").ok_or(Error::Malformed("scanner status"))?;
    let idle = s.child("State").ok_or(Error::Malformed("scanner status"))?.text.trim() == "Idle";
    let mut lines = Vec::new();
    s.all("JobInfo", &mut lines);
    let jobs = lines
        .iter()
        .filter_map(|j| {
            Some(JobEntry {
                job: Job::parse(j.value("JobUri")?).ok()?,
                running: matches!(j.value("JobState")?, "Processing" | "Pending"),
            })
        })
        .collect();
    Ok(ScannerStatus { idle, jobs })
}

/// Name and identifier according to the scanner.
pub(crate) fn identify(printer: &Printer, cancel: &CancelToken) -> Result<(String, String)> {
    let x = xml::parse(&get(printer, "/eSCL/ScannerCapabilities", cancel)?)?;
    let w = |n| {
        x.value(n)
            .filter(|t| !t.is_empty() && t.len() <= 128)
            .map(str::to_owned)
            .ok_or(Error::Malformed("scanner capabilities"))
    };
    Ok((w("MakeAndModel")?, w("UUID")?.to_ascii_lowercase()))
}

fn get(printer: &Printer, path: &str, cancel: &CancelToken) -> Result<Vec<u8>> {
    let a = Request {
        method: "GET",
        port: printer.ports.https,
        path,
        content_type: "",
        data: &[],
        limit: 256 * 1024,
    };
    let r = http::send(printer, &a, &Deadline::new(SHORT, cancel))?;
    if r.head.status == 200 {
        Ok(r.data)
    } else {
        Err(Error::Rejected(r.head.status))
    }
}
