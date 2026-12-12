//! What this host's backend declares, read from the host each time it is asked, so a caller sees
//! the manager, the controllers and the counters as they are now; and the host's load, memory and
//! pressure, which a run samples while it lasts.

#[cfg(target_os = "linux")]
use crate::capabilities::Readings;
use crate::capabilities::{Declared, PeakKind};

/// The Linux host readings. With `scopes` false the manager is not asked and reads as unable to
/// make scopes, as for a queue that runs without them.
#[cfg(target_os = "linux")]
pub fn readings(scopes: bool) -> Readings {
    Readings {
        manager: if scopes {
            crate::isolation::systemd::cgroup::manager::state()
        } else {
            Ok(false)
        },
        io: crate::isolation::systemd::scope::io_state(),
        cpu: crate::isolation::systemd::scope::cpu_state(),
        swap: crate::isolation::systemd::scope::swap_state(),
        write_sampling: crate::process::writes::sampling_available(),
    }
}

/// What this host's backend can enforce and measure. `scopes` false selects the process-group
/// backend on Linux even where a user manager runs; elsewhere it changes nothing.
#[cfg(target_os = "linux")]
pub fn declared(scopes: bool) -> Declared {
    Declared::linux(readings(scopes))
}

/// What the `darwin` backend holds on this host, probed once per process.
#[cfg(target_os = "macos")]
pub fn declared(_scopes: bool) -> Declared {
    super::darwin::backend::declared()
}

/// What the `job` backend holds on this host, probed once per process.
#[cfg(windows)]
pub fn declared(_scopes: bool) -> Declared {
    super::job::backend::declared()
}

/// Whether this host's backend can hold a write cap at all, fixed per platform so help text can
/// say so without a probe: Linux polices one from its write counters, while Windows' Jobs and
/// macOS' groups count no writes for a unit.
pub const HOLDS_WRITE_CAP: bool = cfg!(target_os = "linux");

/// What this host's memory peaks count, fixed per platform, so it is known without a probe: a
/// cgroup's charged pages on Linux, whichever backend runs there, the Job's commit on Windows,
/// and the summed resident memory the case supervisor samples on macOS.
pub fn peak_kind() -> PeakKind {
    #[cfg(target_os = "linux")]
    return PeakKind::ChargedPages;
    #[cfg(target_os = "macos")]
    return PeakKind::Footprint;
    #[cfg(windows)]
    return PeakKind::Commit;
}

/// The `avg10` of one line of `/proc/pressure/<resource>`, as a percentage: `Ok(None)` on a kernel
/// that keeps no pressure, which the load average and memory then stand for, and an error when
/// the file is there but cannot be read. `seen` remembers that the file was once there, so a
/// file that later goes missing is an error.
pub fn pressure(resource: &str, line: &str, seen: &mut bool) -> Result<Option<f64>, Unreadable> {
    match std::fs::read_to_string(format!("/proc/pressure/{resource}")) {
        Ok(text) => {
            *seen = true;
            avg10(&text, line).map(Some).ok_or(Unreadable)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !*seen => Ok(None),
        Err(_) => Err(Unreadable),
    }
}

/// A pressure file that is there, or once was, but could not be read or parsed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unreadable;

/// The `avg10` field of the pressure line that starts with `line`, when it is a percentage.
pub fn avg10(text: &str, line: &str) -> Option<f64> {
    let value: f64 = text
        .lines()
        .find(|l| l.starts_with(line))?
        .split_whitespace()
        .find_map(|f| f.strip_prefix("avg10="))?
        .parse()
        .ok()?;
    (0.0..=100.0).contains(&value).then_some(value)
}

/// The one-minute load average, when it can be read.
pub fn loadavg() -> Option<f64> {
    let value: f64 = std::fs::read_to_string("/proc/loadavg")
        .ok()?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    (value.is_finite() && value >= 0.0).then_some(value)
}

/// The share of the machine's memory that is available, when it can be read.
pub fn available_memory_share() -> Option<f64> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let field = |name: &str| -> Option<f64> {
        text.lines()
            .find(|l| l.starts_with(name))?
            .split_whitespace()
            .nth(1)?
            .parse()
            .ok()
    };
    let (available, total) = (field("MemAvailable:")?, field("MemTotal:")?);
    let share = available / total;
    (total.is_finite() && total > 0.0 && (0.0..=1.0).contains(&share)).then_some(share)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::capabilities::{Enforcement, Kind, Probed};

    #[test]
    fn this_host_declares_what_its_manager_says() {
        let declared = declared(true);
        match crate::isolation::systemd::cgroup::manager::state() {
            Ok(true) => assert_eq!(declared.backend, Kind::Systemd),
            Ok(false) => assert_eq!(declared.memory_cap, Probed::Known(Enforcement::Absent)),
            Err(why) => assert_eq!(declared.memory_cap, Probed::Unread(why)),
        }
    }

    #[test]
    fn a_queue_without_scopes_runs_in_process_groups() {
        let declared = declared(false);
        assert_eq!(declared.backend, Kind::Group);
        assert_eq!(declared.memory_cap, Probed::Known(Enforcement::Absent));
    }
}
