//! Everything the app does with the printer. Finds it again after an address change and closes jobs after a crash.
use crate::config::{self, Settings};
use printer::{
    CancelToken, Error, Printer, Result,
    escl::{self, Area, Job, Phase, Resolution, Scan, ScanContext, ScanSettings, Timeouts},
    ipp, pairing, snmp,
};
use std::path::PathBuf;

pub fn paired() -> Result<Printer> {
    Settings::load()
        .printer
        .and_then(|p| p.printer())
        .ok_or(Error::Unreachable)
}

/// Runs an action with the paired printer. If it does not answer, the action runs once more,
/// at its new address if it has one.
/// Safe only because both errors guarantee that no scan and no print has started.
pub fn with_printer<T>(cancel: &CancelToken, action: impl FnMut(&Printer) -> Result<T>) -> Result<T> {
    with_device(&paired()?, cancel, action)
}

pub fn with_device<T>(p: &Printer, cancel: &CancelToken, mut action: impl FnMut(&Printer) -> Result<T>) -> Result<T> {
    match action(p) {
        Err(e @ (Error::Unreachable | Error::UnknownCertificate { .. })) => {
            // A sleeping printer misses the first attempt and needs a few seconds to wake up
            match pairing::find_again(p, cancel) {
                Ok(found) => {
                    remember_address(&found);
                    action(&found)
                }
                Err(_) if e == Error::Unreachable && !cancel.is_cancelled() => action(p),
                Err(_) => Err(e),
            }
        }
        r => r,
    }
}

pub fn remember_address(p: &Printer) {
    match Settings::update_address(p) {
        Ok(true) => crate::shell::settings_changed(),
        Err(e) => config::log(&format!("address: {e}")),
        _ => {}
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Condition {
    pub status: ipp::Status,
    pub maintenance: snmp::MaintenanceBox,
}

pub fn condition(cancel: &CancelToken) -> Result<Condition> {
    with_printer(cancel, |p| {
        let status = ipp::status(p, cancel)?;
        Ok(Condition {
            status,
            maintenance: snmp::maintenance_box(p.ip).unwrap_or(snmp::MaintenanceBox::Unknown),
        })
    })
}

pub fn resolution(dpi: u32) -> Resolution {
    match dpi {
        0..=100 => Resolution::Dpi100,
        101..=200 => Resolution::Dpi200,
        201..=300 => Resolution::Dpi300,
        301..=600 => Resolution::Dpi600,
        _ => Resolution::Dpi1200,
    }
}

fn job_file() -> PathBuf {
    config::data_folder().join(format!("job-{}.txt", std::process::id()))
}

/// Scans one page. The job's address is on disk before the image is fetched, see [`close_forgotten_jobs`].
/// `Ok` is always a complete page, even if `cancel` was triggered at the last moment, see [`escl::scan`].
pub fn scan(
    dpi: u32,
    colour: bool,
    area: Area,
    after_push: bool,
    cancel: &CancelToken,
    mut phase: impl FnMut(Phase),
) -> Result<Scan> {
    let settings = ScanSettings {
        resolution: resolution(dpi),
        colour,
        area,
    };
    let file = job_file();
    let r = with_printer(cancel, |p| {
        escl::scan(
            p,
            &settings,
            &mut ScanContext {
                after_push,
                cancel: cancel.clone(),
                remember: &mut |j| {
                    document::files::replace(&file, format!("{}\n{}", p.fingerprint, j.path()).as_bytes())
                        .map_err(|e| e.to_string())
                },
                phase: &mut phase,
                timeouts: Timeouts::default(),
            },
        )
    });
    if r.as_ref().is_ok_and(|s| s.closed) {
        let _ = std::fs::remove_file(&file);
    } else {
        close_forgotten_jobs(true);
    }
    r
}

/// Closes jobs left behind by a crash. Never touches jobs of other devices.
pub fn close_forgotten_jobs(own: bool) {
    let Ok(printer) = paired() else { return };
    for e in std::fs::read_dir(config::data_folder()).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(id) = name
            .strip_prefix("job-")
            .and_then(|n| n.strip_suffix(".txt")?.parse::<u32>().ok())
        else {
            continue;
        };
        if (own && id != std::process::id()) || (!own && crate::shell::is_running(id)) {
            continue;
        }
        let Ok(record) = std::fs::read_to_string(e.path()) else {
            continue;
        };
        let Some((fingerprint, path)) = record.split_once('\n') else {
            continue;
        };
        if fingerprint != printer.fingerprint.to_string() {
            continue;
        }
        let done = Job::parse(path.trim()).is_ok_and(|j| escl::close_job(&printer, &j).is_ok());
        if done {
            let _ = std::fs::remove_file(e.path());
        }
    }
}
