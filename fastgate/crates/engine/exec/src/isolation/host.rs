//! What this host's backend declares, read from the host each time it is asked, so a caller sees
//! the manager, the controllers and the counters as they are now; and the host's load, memory and
//! pressure, which a run samples while it lasts.

#[cfg(target_os = "linux")]
use crate::capabilities::Readings;
use crate::capabilities::{Declared, PeakKind};
use fastgate_base::kernel_files;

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

/// Whether the programs a run keeps in the background for its tests may share the run's own memory
/// here, because macOS has no slice to split off for them. Linux needs its slice, whose end proves that a
/// private folder is unused, and Windows starts no copies.
pub const COPIES_SHARE_GRANT: bool = cfg!(target_os = "macos");

/// Whether this host can measure a container's memory from the local cgroup tree, so a service may
/// start with a hard limit above its initial reservation. On macOS containers run in a VM whose
/// memory cannot be read here, and Windows runs no services.
pub const MEASURES_CONTAINER_MEMORY: bool = cfg!(target_os = "linux");

/// Whether what a killed run started runs on here until another fastgate ends it. On Linux systemd
/// ends it, and on Windows the kernel.
pub const LEFTOVERS_RUN_ON: bool = cfg!(target_os = "macos");

/// What this host's memory peaks count, fixed per platform, so it is known without a probe: a
/// cgroup's charged pages on Linux, whichever backend runs there, the Job's commit on Windows,
/// and the summed footprints the darwin backend samples on macOS.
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
            kernel_files::pressure_avg10(&text, line)
                .map(Some)
                .ok_or(Unreadable)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !*seen => Ok(None),
        Err(_) => Err(Unreadable),
    }
}

/// A pressure file that is there, or once was, but could not be read or parsed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unreadable;

/// The one-minute load average, when it can be read.
pub fn loadavg() -> Option<f64> {
    let text = std::fs::read_to_string("/proc/loadavg").ok()?;
    kernel_files::load1(&text).filter(|load| load.is_finite() && *load >= 0.0)
}

/// The share of the machine's memory that is available, when it can be read.
pub fn available_memory_share() -> Option<f64> {
    memory_share(&std::fs::read_to_string("/proc/meminfo").ok()?)
}

fn memory_share(text: &str) -> Option<f64> {
    let available = kernel_files::meminfo(text, "MemAvailable")?;
    let total = kernel_files::meminfo(text, "MemTotal")?;
    (total > 0 && available <= total).then(|| available as f64 / total as f64)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::capabilities::{Enforcement, Kind, Probed};

    #[test]
    fn memory_without_its_kb_unit_is_unread() {
        assert_eq!(
            memory_share("MemTotal: 100 kB\nMemAvailable: 50 kB\n"),
            Some(0.5)
        );
        assert_eq!(
            memory_share("MemTotal: 100 MB\nMemAvailable: 50 MB\n"),
            None
        );
        assert_eq!(memory_share("MemTotal: 100 kB\nMemAvailable: 50\n"), None);
        assert_eq!(memory_share("MemTotal: 0 kB\nMemAvailable: 0 kB\n"), None);
        assert_eq!(memory_share("MemTotal: 20 kB\nMemAvailable: 50 kB\n"), None);
    }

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
