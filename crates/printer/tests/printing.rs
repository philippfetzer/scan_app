//! Print jobs against the simulated printer.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

mod simulator;

use printer::{
    CancelToken, Error, Result,
    ipp::JobState,
    printing::{self, Paper, PrintContext, PrintSettings, Raster, Timeouts},
};
use simulator::{Simulator, ipp_reply, ipp_status};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

const TIMES: Timeouts = Timeouts {
    poll: Duration::from_millis(30),
    stall: Duration::from_millis(150),
    silence: Duration::from_millis(1200),
    blocked: Duration::from_secs(20),
    lost: Duration::from_millis(500),
    cancel: Duration::from_secs(2),
    idle: Duration::from_secs(5),
};

/// Noise does not compress, so the page is much larger than all buffers on the way
static PAGE: LazyLock<Raster> = LazyLock::new(|| {
    let (w, h) = Paper::A4.pixels();
    let mut z = 1u32;
    let page: Vec<u8> = (0..w * h * 3)
        .map(|_| {
            z = z.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (z >> 24) as u8
        })
        .collect();
    let mut r = Raster::new(PrintSettings {
        paper: Paper::A4,
        colour: true,
        duplex: false,
        high_quality: false,
    });
    r.add(&page, 1).unwrap();
    r
});
const STOP_AT: usize = 200_000;

fn print_with(n: &Simulator, cancel: &CancelToken, follows: bool, seen: &mut dyn FnMut(JobState)) -> Result<JobState> {
    printing::print(
        &n.printer,
        &PAGE,
        &mut PrintContext {
            cancel: cancel.clone(),
            follows,
            state: seen,
            timeouts: TIMES,
        },
    )
}

fn print(n: &Simulator) -> Result<JobState> {
    print_with(n, &CancelToken::new(), false, &mut |_| ())
}

fn later(ms: u64, action: impl FnOnce() + Send + 'static) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(ms));
        action();
    });
}

/// Status with a reason, from a printer that offers everything needed
fn status(state: i32, reason: &str) -> Vec<u8> {
    let mut b = simulator::body(&ipp_reply(&[(4, "printer-state", state)])).to_vec();
    b.pop();
    for operation in [2, 5, 6, 8, 9i32] {
        b.extend([0x23, 0, 20]);
        b.extend(b"operations-supported");
        b.extend([0, 4]);
        b.extend(operation.to_be_bytes());
    }
    b.extend([0x44, 0, 21]);
    b.extend(b"printer-state-reasons");
    b.extend([0, reason.len() as u8]);
    b.extend(reason.as_bytes());
    b.push(3);
    simulator::as_http("application/ipp", &b)
}

#[test]
fn job_exists_before_its_data() {
    let n = Simulator::new();
    let mut seen = Vec::new();
    assert_eq!(
        print_with(&n, &CancelToken::new(), false, &mut |s| seen.push(s)),
        Ok(JobState::Done)
    );
    let l = n.state();
    assert_eq!((l.jobs_created, l.printed.len(), l.job_open), (1, 1, false));
    assert!(l.printed[0].starts_with(b"RaS2PwgRaster"));
    assert_eq!(seen[0], JobState::Waiting);
}

#[test]
fn cancel_stops_a_job_that_is_still_being_sent() {
    let n = Simulator::new();
    n.state().hold_at = Some(STOP_AT);
    n.state().cancel_delay = 2;
    let (cancel, mut cancelled) = (CancelToken::new(), None);
    let result = print_with(&n, &cancel, false, &mut |s| {
        // The real state is known while the data is still on its way
        if s == JobState::Running && n.state().sending >= STOP_AT {
            cancelled.get_or_insert_with(Instant::now);
            cancel.cancel();
        }
    });
    assert_eq!(result, Ok(JobState::Cancelled));
    let time = cancelled.expect("real state while sending").elapsed();
    assert!(time < Duration::from_secs(4), "{time:?}");
    let l = n.state();
    assert!(l.job_cancelled && l.printed.is_empty() && !l.job_open);
    assert!(l.sending < 2_000_000, "{} bytes", l.sending);
}

#[test]
fn cancel_without_confirmation_is_unknown() {
    let n = Simulator::new();
    n.state().hold_at = Some(STOP_AT);
    n.state().cancel_refusals = usize::MAX;
    let cancel = CancelToken::new();
    let c = cancel.clone();
    n.when_sending(STOP_AT, move || c.cancel());
    assert_eq!(print_with(&n, &cancel, false, &mut |_| ()), Err(Error::ReplyLost));
}

#[test]
fn cancelling_waits_for_the_end_of_the_page() {
    let n = Simulator::new();
    let cancel = |limit| printing::cancel_job(&n.printer, 7, Duration::from_millis(limit));
    // Accepted, but the current sheet still has to come out
    n.state().cancel_delay = 3;
    assert_eq!(cancel(5000), Ok(JobState::Cancelled));
    // Refused because the job has just ended
    n.state().job_cancelled = false;
    n.state().cancel_refusals = usize::MAX;
    assert_eq!(cancel(5000), Ok(JobState::Done));
    n.state().job_state = 5;
    assert_eq!(cancel(300), Err(Error::ReplyLost));
}

#[test]
fn job_cancelled_at_the_panel() {
    let n = Simulator::new();
    n.state().hold_at = Some(STOP_AT);
    n.state().job_state = 7;
    assert_eq!(print(&n), Ok(JobState::Cancelled));
    assert!(n.state().printed.is_empty());
}

#[test]
fn falls_back_only_after_a_clear_refusal() {
    // Not offered
    let n = Simulator::new();
    n.state().ipp = ipp_reply(&[(4, "printer-state", 3)]);
    assert_eq!(print(&n), Ok(JobState::Done));
    assert_eq!(n.state().jobs_created, 0);
    assert_eq!(n.state().printed.len(), 1);
    // Offered but refused
    let n = Simulator::new();
    n.state().create_reply = Some(ipp_status(0x0501));
    assert_eq!(print(&n), Ok(JobState::Done));
    assert_eq!(n.state().printed.len(), 1);
    // Unclear or temporary answers: nothing else is tried
    for (reply, expected) in [
        (Vec::new(), Error::ConnectionLost),
        (ipp_status(0x0507), Error::Busy),
        (ipp_status(0), Error::Malformed("job number")),
        (
            b"HTTP/1.1 500 X\r\nContent-Length: 0\r\n\r\n".to_vec(),
            Error::Rejected(500),
        ),
    ] {
        n.state().create_reply = Some(reply);
        assert_eq!(print(&n), Err(expected));
        assert_eq!(n.state().printed.len(), 1);
    }
}

#[test]
fn cancelling_without_a_job_number_is_honest() {
    let n = Simulator::new();
    n.state().ipp = ipp_reply(&[(4, "printer-state", 3)]);
    n.state().hold_at = Some(STOP_AT);
    let cancel = CancelToken::new();
    let c = cancel.clone();
    n.when_sending(STOP_AT, move || c.cancel());
    let start = Instant::now();
    assert_eq!(print_with(&n, &cancel, false, &mut |_| ()), Err(Error::ReplyLost));
    assert!(start.elapsed() < Duration::from_secs(2), "sending goes on");
}

#[test]
fn broken_connection_leaves_no_open_job() {
    let n = Simulator::new();
    n.state().drop_at = Some(STOP_AT);
    assert_eq!(print(&n), Ok(JobState::Failed));
    let l = n.state();
    assert_eq!((l.jobs_created, l.printed.len()), (1, 0), "sent only once");
    assert!(l.job_cancelled && !l.job_open);
}

#[test]
fn lost_reply_is_settled_by_the_state_of_the_job() {
    let n = Simulator::new();
    n.state().print_reply_lost = true;
    assert_eq!(print(&n), Ok(JobState::Done));
    assert_eq!(n.state().printed.len(), 1);
    // Without a number nobody knows
    n.state().ipp = ipp_reply(&[(4, "printer-state", 3)]);
    assert_eq!(print(&n), Err(Error::ReplyLost));
    assert_eq!(n.state().printed.len(), 2);
}

#[test]
fn only_silence_ends_a_job() {
    let n = Simulator::new();
    n.state().hold_at = Some(STOP_AT);
    let start = Instant::now();
    assert_eq!(print(&n), Ok(JobState::Failed));
    assert!((TIMES.silence..Duration::from_secs(4)).contains(&start.elapsed()));
    assert!(n.state().job_cancelled);

    // Slow but steady: much longer in total than the printer may stay silent
    let n = std::sync::Arc::new(Simulator::new());
    n.state().hold_at = Some(STOP_AT);
    let m = n.clone();
    later(0, move || {
        for i in 1..12 {
            std::thread::sleep(Duration::from_millis(300));
            m.state().hold_at = Some(STOP_AT + i * 2_000_000);
        }
        m.state().hold_at = None;
    });
    let start = Instant::now();
    assert_eq!(print(&n), Ok(JobState::Done));
    assert!(start.elapsed() > TIMES.silence * 2);
}

#[test]
fn waits_for_paper_and_says_so() {
    let n = std::sync::Arc::new(Simulator::new());
    n.state().ipp = status(3, "none");
    n.state().hold_at = Some(STOP_AT);
    let m = n.clone();
    n.when_sending(STOP_AT, move || m.state().ipp = status(3, "media-empty-report"));
    let mut stopped = false;
    let result = print_with(&n, &CancelToken::new(), false, &mut |s| {
        if s == JobState::Stopped && !stopped {
            stopped = true;
            // Somebody takes longer to add paper than the printer may be silent otherwise
            let m = n.clone();
            later(2 * TIMES.silence.as_millis() as u64, move || {
                m.state().ipp = status(3, "none");
                m.state().hold_at = None;
            });
        }
    });
    assert_eq!(result, Ok(JobState::Done));
    assert!(stopped);
    assert_eq!(n.state().printed.len(), 1);
}

#[test]
fn next_copy_waits_until_the_printer_is_idle() {
    let n = std::sync::Arc::new(Simulator::new());
    n.state().ipp = status(4, "none");
    // Somebody else is printing
    assert_eq!(print(&n), Err(Error::Busy));
    let m = n.clone();
    later(400, move || m.state().ipp = status(3, "none"));
    assert_eq!(
        print_with(&n, &CancelToken::new(), true, &mut |_| ()),
        Ok(JobState::Done)
    );
    assert_eq!(n.state().printed.len(), 1);
}
