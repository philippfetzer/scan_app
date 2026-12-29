//! Socket with total deadline and cancelling. Every read and write waits for at most [`TICK`] at a time.
use crate::{Error, Result};
use socket2::{Domain, Protocol, Socket, Type};
use std::io::{self, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4, TcpStream};
use std::os::windows::io::{AsRawSocket, RawSocket};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};
use windows_sys::Win32::Networking::WinSock::{POLLRDNORM, POLLWRNORM, WSAPOLLFD, WSAPoll};

const TICK: Duration = Duration::from_millis(100);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Can be triggered from any thread and stays triggered.
#[derive(Clone, Debug, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

#[derive(Clone)]
pub(crate) struct Deadline {
    end: Instant,
    cancel: CancelToken,
}

impl Deadline {
    pub fn new(duration: Duration, cancel: &CancelToken) -> Self {
        Self {
            end: Instant::now() + duration,
            cancel: cancel.clone(),
        }
    }
    /// For clean-up work that cancelling must not prevent.
    pub fn fixed(duration: Duration) -> Self {
        Self::new(duration, &CancelToken::new())
    }
    pub fn check(&self) -> Result<()> {
        if self.cancel.is_cancelled() {
            Err(Error::Cancelled)
        } else if Instant::now() >= self.end {
            Err(Error::Timeout)
        } else {
            Ok(())
        }
    }
    pub fn rest(&self) -> Duration {
        self.end.saturating_duration_since(Instant::now())
    }
    pub fn sleep(&self, duration: Duration) -> Result<()> {
        let until = Instant::now() + duration;
        loop {
            self.check()?;
            let rest = until.saturating_duration_since(Instant::now());
            if rest.is_zero() {
                return Ok(());
            }
            std::thread::sleep(rest.min(TICK).min(self.rest()));
        }
    }
    /// Cancelling and the deadline take precedence over what the socket reported.
    pub fn classify(&self, otherwise: Error) -> Error {
        self.check().err().unwrap_or(otherwise)
    }
}

/// Waits until one of the sockets is ready. Returns for each socket whether it is ready.
pub(crate) fn ready<const N: usize>(
    sockets: [RawSocket; N],
    for_writing: bool,
    duration: Duration,
) -> io::Result<[bool; N]> {
    let mut p = sockets.map(|s| WSAPOLLFD {
        fd: s as usize,
        events: if for_writing { POLLWRNORM } else { POLLRDNORM },
        revents: 0,
    });
    // Round up, otherwise less than a millisecond left turns into a loop without any pause
    let ms = i32::try_from(duration.as_micros().div_ceil(1000)).unwrap_or(i32::MAX);
    // SAFETY: `p` is a valid array of N entries and outlives the call.
    let n = unsafe { WSAPoll(p.as_mut_ptr(), N as u32, ms) };
    if n < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(p.map(|e| e.revents != 0))
}

pub(crate) struct Connection {
    tcp: TcpStream,
    pub deadline: Deadline,
}

impl Connection {
    pub fn connect(ip: Ipv4Addr, port: u16, deadline: &Deadline) -> Result<Self> {
        let sys = |e: io::Error| Error::System(e.to_string());
        let s = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP)).map_err(sys)?;
        s.set_nonblocking(true).map_err(sys)?;
        let end = Instant::now() + CONNECT_TIMEOUT;
        match s.connect(&SocketAddrV4::new(ip, port).into()) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::WouldBlock || e.raw_os_error() == Some(10036) => loop {
                deadline.check()?;
                let rest = end.saturating_duration_since(Instant::now());
                if rest.is_zero() {
                    return Err(Error::Unreachable);
                }
                if let [true] = ready([s.as_raw_socket()], true, rest.min(TICK).min(deadline.rest())).map_err(sys)? {
                    if s.take_error().map_err(sys)?.is_some() || s.peer_addr().is_err() {
                        return Err(Error::Unreachable);
                    }
                    break;
                }
            },
            Err(_) => return Err(Error::Unreachable),
        }
        let tcp: TcpStream = s.into();
        let _ = tcp.set_nodelay(true);
        Ok(Self {
            tcp,
            deadline: deadline.clone(),
        })
    }

    /// For incoming connections.
    pub fn from_stream(tcp: TcpStream, deadline: Deadline) -> io::Result<Self> {
        tcp.set_nonblocking(true)?;
        Ok(Self { tcp, deadline })
    }

    fn attempt(
        &mut self,
        for_writing: bool,
        mut action: impl FnMut(&mut TcpStream) -> io::Result<usize>,
    ) -> io::Result<usize> {
        loop {
            self.deadline.check().map_err(|e| io::Error::other(e.to_string()))?;
            match action(&mut self.tcp) {
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    ready([self.tcp.as_raw_socket()], for_writing, TICK.min(self.deadline.rest()))?;
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                r => return r,
            }
        }
    }
}

impl Read for Connection {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.attempt(false, |t| t.read(buffer))
    }
}

impl Write for Connection {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.attempt(true, |t| t.write(data))
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
