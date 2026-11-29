//! What recent runs of a target measured: their peak memory, CPU time and wall time. The queue
//! estimates a run's memory from its target's recent peaks, and how long a lease will last from
//! its recent wall times. A file per target keeps the last runs, newest last.

use crate::model::{FORMAT, now_ms};
use crate::store::{Store, io};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// How many recent runs a target keeps.
pub const KEEP: usize = 20;

/// One measured run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Measured {
    pub at_ms: u64,
    /// Bytes at the peak of the run's whole process tree.
    pub peak: u64,
    pub cpu_usec: Option<u64>,
    pub wall_ms: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Peaks {
    format: u32,
    runs: Vec<Measured>,
}

/// What the history says about a target's next run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Estimate {
    /// The largest recent peak, with a quarter more for headroom, rounded up to a MiB.
    pub memory: u64,
    /// The median recent wall time.
    pub wall_ms: u64,
    /// How many runs it is drawn from.
    pub runs: usize,
}

impl Store {
    /// Adds one measured run of `target` in `project`. Two runs that finish at once may each keep
    /// only its own write; a lost sample makes the next estimate a little older, never wrong.
    pub fn record_run(
        &self,
        project: &str,
        target: &str,
        m: Measured,
    ) -> fast_gate_diag::Result<()> {
        let path = self.peaks_file(project, target);
        let mut peaks = read(&path).unwrap_or_default();
        peaks.format = FORMAT;
        peaks.runs.push(m);
        let excess = peaks.runs.len().saturating_sub(KEEP);
        peaks.runs.drain(..excess);
        let dir = path.parent().unwrap_or(&path).to_path_buf();
        std::fs::create_dir_all(&dir).map_err(|e| io(&dir, "created", &e))?;
        let tmp = dir.join(format!(".new-{}-{}", std::process::id(), now_ms()));
        let text = serde_json::to_vec(&peaks).map_err(|e| io(&path, "written", &e.into()))?;
        std::fs::write(&tmp, text).map_err(|e| io(&tmp, "written", &e))?;
        std::fs::rename(&tmp, &path).map_err(|e| io(&path, "written", &e))
    }

    /// The estimate for the next run of `target`, or `None` before its first measured run.
    pub fn estimate(&self, project: &str, target: &str) -> Option<Estimate> {
        let peaks = read(&self.peaks_file(project, target))?;
        estimate(&peaks.runs)
    }

    fn peaks_file(&self, project: &str, target: &str) -> PathBuf {
        self.dir("peaks")
            .join(safe(project))
            .join(format!("{}.json", safe(target)))
    }
}

fn read(path: &std::path::Path) -> Option<Peaks> {
    let peaks: Peaks = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    (peaks.format == FORMAT).then_some(peaks)
}

/// The estimate from these runs, or `None` for none.
pub fn estimate(runs: &[Measured]) -> Option<Estimate> {
    let top = runs.iter().map(|m| m.peak).max()?;
    let mib = 1u64 << 20;
    let memory = (top + top / 4).div_ceil(mib) * mib;
    let mut walls: Vec<u64> = runs.iter().map(|m| m.wall_ms).collect();
    walls.sort_unstable();
    Some(Estimate {
        memory,
        wall_ms: walls[walls.len() / 2],
        runs: runs.len(),
    })
}

/// A name as one file name: letters, digits, `-`, `_` and `.` kept, anything else as `_`, and a
/// hash of the whole name after it, so two names that map alike still differ.
fn safe(name: &str) -> String {
    let kept: String = name
        .chars()
        .take(48)
        .map(|c| {
            if c.is_ascii_alphanumeric() || "-_.".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    let hash = name.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    });
    format!("{}-{hash:016x}", kept.trim_start_matches('.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(peak: u64, wall_ms: u64) -> Measured {
        Measured {
            at_ms: 0,
            peak,
            cpu_usec: None,
            wall_ms,
        }
    }

    #[test]
    fn the_estimate_takes_the_top_peak_with_headroom_and_the_median_time() {
        let mib = 1 << 20;
        let e = estimate(&[m(100 * mib, 10), m(400 * mib, 30), m(200 * mib, 20)]).expect("some");
        assert_eq!(e.memory, 500 * mib);
        assert_eq!(e.wall_ms, 20);
        assert_eq!(estimate(&[]), None);
    }

    #[test]
    fn a_target_keeps_its_last_runs() {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(dir.path()).expect("store");
        for i in 0..(KEEP as u64 + 5) {
            store.record_run("p", "a/b c", m(i, i)).expect("record");
        }
        let e = store.estimate("p", "a/b c").expect("estimate");
        assert_eq!(e.runs, KEEP);
        assert!(store.estimate("p", "other").is_none());
        assert_ne!(safe("a/b"), safe("a_b"));
    }
}
