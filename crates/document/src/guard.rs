//! A small PDF can unpack to more than any PC holds, in many ways, and running out of memory ends a program at once.
//! So another process of this program reads an unknown PDF first. Windows limits its memory and we limit its time. What
//! it has survived can be read here as well.
use crate::{Error, Result, pdf};
use std::{
    ffi::OsString,
    io::{Read, Write},
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::OnceLock,
};
use windows_sys::Win32::{
    Foundation::WAIT_OBJECT_0,
    System::{
        JobObjects::*,
        Threading::{CREATE_NO_WINDOW, WaitForSingleObject},
    },
};

/// For the program itself, and how much of it may be needed for every byte of the file
const MEMORY: usize = 512 << 20;
const PER_BYTE: usize = 5;
const MILLISECONDS: u32 = 60_000;

static PROGRAM: OnceLock<(PathBuf, Vec<OsString>)> = OnceLock::new();

/// Says how to start the process that calls [`serve`]. Without this, files are read directly.
pub fn use_program(program: PathBuf, arguments: &[&str]) {
    let _ = PROGRAM.set((program, arguments.iter().map(OsString::from).collect()));
}

/// Tries to read a PDF. Whether it is damaged or needs another password is not decided here.
pub(crate) fn probe(data: &[u8], password: Option<&str>) -> Result<()> {
    let Some((program, arguments)) = PROGRAM.get() else {
        return Ok(());
    };
    let mut child = Command::new(program)
        .args(arguments)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    // It waits for the file, so nothing is read before the limits apply
    let r = limit(&child, MEMORY.saturating_add(data.len().saturating_mul(PER_BYTE)))
        .and_then(|job| ask(&mut child, data, password).map(|()| job));
    let _ = child.kill();
    let _ = child.wait();
    r.map(drop)
}

fn ask(child: &mut Child, data: &[u8], password: Option<&str>) -> Result<()> {
    let mut input = child.stdin.take().ok_or(Error::NotFound)?;
    let secret = password.unwrap_or_default().as_bytes();
    let head = [
        &[u8::from(password.is_some())][..],
        &(secret.len() as u32).to_le_bytes(),
        secret,
    ]
    .concat();
    input.write_all(&head)?;
    input.write_all(data)?;
    drop(input);
    // SAFETY: the handle stays open as long as `child`.
    let ended = unsafe { WaitForSingleObject(child.as_raw_handle(), MILLISECONDS) } == WAIT_OBJECT_0;
    if ended && child.wait()?.success() {
        Ok(())
    } else {
        Err(Error::TooLarge)
    }
}

/// The process ends with the returned handle at the latest.
fn limit(child: &Child, memory: usize) -> Result<OwnedHandle> {
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_PROCESS_MEMORY
        | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
    limits.ProcessMemoryLimit = memory;
    // SAFETY: the job handle is checked before it gets an owner, and the structure has the announced size.
    let ok = unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return Err(std::io::Error::last_os_error().into());
        }
        let job = OwnedHandle::from_raw_handle(job);
        let set = SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of_val(&limits) as u32,
        );
        (set != 0 && AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) != 0).then_some(job)
    };
    ok.ok_or_else(|| std::io::Error::last_os_error().into())
}

/// The other side: reads the file from the standard input. Reaching the end is the whole answer.
pub fn serve() -> i32 {
    let mut input = std::io::stdin().lock();
    let mut work = || -> std::io::Result<()> {
        let mut head = [0; 5];
        input.read_exact(&mut head)?;
        let [known, length @ ..] = head;
        let mut secret = vec![0; u32::from_le_bytes(length) as usize];
        input.read_exact(&mut secret)?;
        let mut data = Vec::new();
        input.read_to_end(&mut data)?;
        let secret = String::from_utf8_lossy(&secret);
        pdf::rehearse(&data, (known == 1).then_some(&secret));
        Ok(())
    };
    i32::from(work().is_err())
}
