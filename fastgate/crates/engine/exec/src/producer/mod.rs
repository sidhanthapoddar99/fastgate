//! A target's producers, the same way on every backend: one is started in the unit that holds the
//! target, placed there before any of its workload runs, its output drained, and the unit proved
//! empty before the target's width goes back. The backend arms sit behind these types, so a run
//! names none of them.

use crate::process::Retire;
use crate::process::owned::WorkPhase;
use crate::process::room::Checked;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

mod home;
mod leader;
#[cfg(test)]
mod tests;
pub mod texts;

#[cfg(windows)]
pub(crate) use home::end_jobs;
#[cfg(all(test, windows))]
pub(crate) use home::end_these_jobs;
pub use home::{Composed, Home, Settled, Slice, cases_apart, slice_cpu};
#[cfg(all(target_os = "linux", any(test, feature = "test-isolation")))]
pub use home::{FAKE_CPU_USEC, FAKE_PEAK, placement_of};
pub use leader::{Ending, Exited, Leader, Producer, Stream, reap};

/// How a backend shows that a started producer sits in its unit before its workload runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    /// A startup shell blocks on a gate, then leaves a marker just before the workload's exec,
    /// which the launcher reads once the producer ended.
    Marker,
    /// The producer is created suspended inside its unit and resumed once the gate opens.
    Suspended,
    /// Creation places it in its unit, so the gate opens before the spawn.
    Atomic,
}

/// Whether a producer owns its unit's processes alone, or shares the enclosing tree with sibling
/// cases that another call proves retired.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sharing {
    Exclusive,
    SeparateCase,
}

/// How a unit's producers retired, and the fault that retirement met, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Retired {
    pub retire: Retire,
    pub fault: Option<String>,
}

/// One read of a unit's CPU counter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cpu {
    /// The unit's backend counts no CPU, or its counter could not be read.
    Unknown,
    /// The unit holds no counter now: before its first producer, or once it was collected.
    Absent,
    /// Microseconds charged.
    Usec(u64),
}

/// What a unit measured of its producers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sample {
    /// The unit's peak memory, when its backend measures one.
    pub peak_bytes: Option<u64>,
    /// The folder whose counters charge the unit's writes, when its backend keeps one.
    pub writes: Option<PathBuf>,
}

/// The words that start a program at a lower priority, which every process it starts inherits: none
/// where the system has no such program, and then its processes compete as equals.
pub fn yielding() -> Vec<String> {
    if cfg!(windows) {
        return Vec::new();
    }
    let search = std::env::var_os("PATH").unwrap_or_default();
    let nice = fastgate_base::executable::which(Path::new("/"), &search, "nice");
    let words = |nice: PathBuf| {
        vec![
            nice.to_string_lossy().into_owned(),
            "-n".into(),
            "10".into(),
        ]
    };
    nice.map(words).unwrap_or_default()
}

/// What one producer is started with.
pub struct Spec<'a> {
    /// The wrap words, then the runner's argv.
    pub argv: &'a [String],
    /// The target's, the runner's and the lease's variables, in order.
    pub env: Vec<(String, String)>,
    /// Prefixes of variables whose names a shell cannot export, passed through `env` after the
    /// startup checks.
    pub unexported: &'a [&'static str],
    /// Inherited environment variables to unset before applying `env`.
    pub removed: &'a [&'a str],
    /// Only the named variables reach the workload.
    pub isolated: bool,
    /// Its processes yield the CPU to the run's others. A Job's producer starts below the normal
    /// priority; elsewhere the caller put [`yielding`] before `argv`.
    pub low: bool,
    pub cwd: &'a Path,
    /// Where the startup shell leaves its marker; unused where placement is atomic or suspended.
    pub marker: PathBuf,
}

/// The queue's check of a held share: wait for room before the start, take one fresh reading
/// before the workload is let run. It gives a wait that was long enough to tell.
pub type Check<'a> = dyn Fn(WorkPhase, Option<Instant>, &mut dyn FnMut() -> fastgate_diag::Result<()>) -> Checked
    + Send
    + Sync
    + 'a;

/// Waits until the machine has room for a start, for at most `limit`. Whoever starts a producer
/// calls this first and only then begins its time and its limit, so the wait is part of neither.
pub fn wait_for_room(check: Option<&Check<'_>>, limit: Option<Duration>) -> Checked {
    let until = limit.and_then(|limit| Instant::now().checked_add(limit));
    check.map_or(Ok(None), |check| {
        check(WorkPhase::Preflight, until, &mut || Ok(()))
    })
}

/// What the start of a producer that has room waits on before the workload may run.
pub struct Gate<'a> {
    pub deadline: Option<Instant>,
    pub check: Option<&'a Check<'a>>,
    /// Called with the producer's process ID once it sits in its unit, before the gate opens.
    pub placed: &'a mut dyn FnMut(u32) -> io::Result<()>,
}

/// Why a producer was not shown to have reached its workload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartFault {
    /// The marker was there, but could not be removed.
    MarkerKept(String),
    /// The startup shell ran, but the workload's exec failed.
    NotExecuted,
    /// No marker: the startup checks refused the unit it was placed in.
    Unplaced(String),
    /// No marker, and no unit was asked for.
    Unstarted(String),
}

/// Whether a producer that ended reached its workload. A marker placement reads the marker the
/// startup shell left and removes it; the other placements proved it at the spawn.
pub fn confirm_started(
    placement: Placement,
    marker: &Path,
    scoped: bool,
) -> Result<(), StartFault> {
    match placement {
        Placement::Marker => {}
        Placement::Suspended | Placement::Atomic => return Ok(()),
    }
    let read = std::fs::read(marker);
    let removed = std::fs::remove_file(marker);
    match read {
        Ok(bytes) if bytes == b"ready" => {
            removed.map_err(|why| StartFault::MarkerKept(why.to_string()))
        }
        Ok(_) => Err(StartFault::NotExecuted),
        Err(why) if scoped => Err(StartFault::Unplaced(why.to_string())),
        Err(why) => Err(StartFault::Unstarted(why.to_string())),
    }
}
