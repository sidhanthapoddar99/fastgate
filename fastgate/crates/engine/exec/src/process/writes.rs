//! Write charges and the processor time read alongside them for a whole stage.

pub use super::writes_usage::Usage;
use crate::isolation::handle::Handle;
use std::time::Duration;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{Reading, Window, Worker, cgroup_bytes, sampling_available};
#[cfg(target_os = "linux")]
pub(crate) use linux::{proc_bytes, reaping};
#[cfg(not(target_os = "linux"))]
mod uncounted;
#[cfg(not(target_os = "linux"))]
pub use uncounted::{Reading, Window, Worker};

/// Read at the boundaries of a stage that waits for all its children. Overlapping tools
/// count together. Neither counter can be attributed to one of them alone.
pub struct Totals {
    pub bytes: Option<u64>,
    pub cpu: Option<Duration>,
}

impl Totals {
    /// A run slice includes the worker and all its tools. Where the run has no slice of its
    /// own, count the children the worker waited for and their own children alongside writes.
    #[cfg(unix)]
    pub fn read<'a>(_held: impl FnOnce() -> Option<&'a Handle>) -> Self {
        use nix::sys::resource::{UsageWho, getrusage};
        let usage = getrusage(UsageWho::RUSAGE_CHILDREN).ok();
        #[cfg(target_os = "linux")]
        let cpu = match _held() {
            Some(Handle::Slice { dir, .. }) => {
                crate::isolation::systemd::cgroup::usage::cpu_usec(dir).map(Duration::from_micros)
            }
            _ => usage.as_ref().and_then(children_cpu),
        };
        Self {
            #[cfg(target_os = "linux")]
            bytes: linux::blocks(|| usage).and_then(|blocks| blocks.checked_mul(512)),
            #[cfg(target_os = "linux")]
            cpu,
            #[cfg(not(target_os = "linux"))]
            bytes: None,
            #[cfg(not(target_os = "linux"))]
            cpu: usage.as_ref().and_then(children_cpu),
        }
    }

    /// A private run Job counts its worker and the tools in all its nested Jobs.
    #[cfg(windows)]
    pub fn read<'a>(held: impl FnOnce() -> Option<&'a Handle>) -> Self {
        Self {
            bytes: None,
            cpu: held().and_then(crate::isolation::job::run_cpu),
        }
    }

    pub fn since(self, before: Self) -> Self {
        Self {
            bytes: self
                .bytes
                .zip(before.bytes)
                .and_then(|(end, start)| end.checked_sub(start)),
            cpu: self
                .cpu
                .zip(before.cpu)
                .and_then(|(end, start)| end.checked_sub(start)),
        }
    }
}

#[cfg(unix)]
fn children_cpu(usage: &nix::sys::resource::Usage) -> Option<Duration> {
    use nix::sys::time::TimeValLike;
    let us = usage.user_time().num_microseconds() + usage.system_time().num_microseconds();
    u64::try_from(us).ok().map(Duration::from_micros)
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn a_stage_in_a_slice_counts_only_its_delta_and_never_mixes_counters() {
    let dir = tempfile::tempdir().unwrap();
    let slice = Handle::Slice {
        unit: "run.slice".to_owned(),
        dir: dir.path().to_owned(),
        ownership: Default::default(),
    };
    let file = dir.path().join("cpu.stat");
    let read = || Totals::read(|| Some(&slice));
    std::fs::write(&file, "usage_usec 700").unwrap();
    let first = read();
    std::fs::write(&file, "usage_usec 2400").unwrap();
    assert_eq!(read().since(first).cpu, Some(Duration::from_micros(1700)));
    let second = read();
    std::fs::write(&file, "usage_usec 1200").unwrap();
    assert_eq!(read().since(second).cpu, None);
    let third = read();
    std::fs::write(&file, "usage_usec bad").unwrap();
    assert_eq!(read().since(third).cpu, None);
}
