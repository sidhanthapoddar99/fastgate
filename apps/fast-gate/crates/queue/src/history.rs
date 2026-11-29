//! What recent runs of a target measured: their peak memory, CPU time and wall time. The queue
//! estimates a run's memory from its target's recent peaks, and how long a lease will last from
//! its recent wall times. A file per project, target and class keeps the last runs, newest last:
//! a one-test edit run of a target needs far less than its suite.
//!
//! Every update holds the file's own lock from the read to the rename, so two runs that finish at
//! once both keep their sample, and the largest peak is never lost. A run's fields that a later
//! version adds survive a rewrite by this one.

use crate::model::{Class, FORMAT, now_ms};
use crate::store::{Store, io, make_dir, read_small};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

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
    /// Each run as it was written, so a field this version does not know is kept.
    runs: Vec<Value>,
    #[serde(flatten)]
    rest: Map<String, Value>,
}

impl Peaks {
    fn measured(&self) -> Vec<Measured> {
        let each = |v: &Value| serde_json::from_value(v.clone()).ok();
        self.runs.iter().filter_map(each).collect()
    }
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
    /// Adds one measured run of `target` in `project`, of `class`, under the file's lock.
    pub fn record_run(
        &self,
        project: &str,
        target: &str,
        class: Class,
        m: Measured,
    ) -> fast_gate_diag::Result<()> {
        let path = self.peaks_file(project, target, class);
        let dir = path.parent().unwrap_or(&path).to_path_buf();
        make_dir(&dir)?;
        let _lock = lock(&path.with_extension("lock"))?;
        let mut peaks = read(&path).unwrap_or_default();
        peaks.format = FORMAT;
        let new = serde_json::to_value(m).map_err(|e| io(&path, "written", &e.into()))?;
        peaks.runs.push(new);
        let excess = peaks.runs.len().saturating_sub(KEEP);
        peaks.runs.drain(..excess);
        let tmp = dir.join(format!(".new-{}-{}", std::process::id(), now_ms()));
        let text = serde_json::to_vec(&peaks).map_err(|e| io(&path, "written", &e.into()))?;
        std::fs::write(&tmp, text).map_err(|e| io(&tmp, "written", &e))?;
        std::fs::rename(&tmp, &path).map_err(|e| io(&path, "written", &e))
    }

    /// The estimate for the next run of `target` of `class`, or `None` before its first measured
    /// run.
    pub fn estimate(&self, project: &str, target: &str, class: Class) -> Option<Estimate> {
        let peaks = read(&self.peaks_file(project, target, class))?;
        estimate(&peaks.measured())
    }

    fn peaks_file(&self, project: &str, target: &str, class: Class) -> PathBuf {
        let class = match class {
            Class::Edit => "edit",
            Class::Suite => "suite",
        };
        self.dir("peaks")
            .join(safe(project))
            .join(format!("{}.{class}.json", safe(target)))
    }
}

/// Takes the lock at `path`, made if missing, waiting for it. Never through a link.
fn lock(path: &Path) -> fast_gate_diag::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(path)
        .map_err(|e| io(path, "opened", &e))?;
    file.lock().map_err(|e| io(path, "locked", &e))?;
    Ok(file)
}

fn read(path: &Path) -> Option<Peaks> {
    let peaks: Peaks = serde_json::from_slice(&read_small(path).ok()??).ok()?;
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
    fn a_target_keeps_its_last_runs_per_class() {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(dir.path()).expect("store");
        for i in 0..(KEEP as u64 + 5) {
            store
                .record_run("p", "a/b c", Class::Suite, m(i, i))
                .expect("record");
        }
        let e = store
            .estimate("p", "a/b c", Class::Suite)
            .expect("estimate");
        assert_eq!(e.runs, KEEP);
        assert!(store.estimate("p", "other", Class::Suite).is_none());
        assert!(
            store.estimate("p", "a/b c", Class::Edit).is_none(),
            "a one-test run does not inherit its suite's peak"
        );
        assert_ne!(safe("a/b"), safe("a_b"));
    }

    #[test]
    fn runs_that_finish_at_once_all_keep_their_samples() {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(dir.path()).expect("store");
        std::thread::scope(|s| {
            for t in 0..4u64 {
                let store = &store;
                s.spawn(move || {
                    for i in 0..5 {
                        let peak = 1 + t * 10 + i;
                        store
                            .record_run("p", "t", Class::Suite, m(peak, 1))
                            .expect("record");
                    }
                });
            }
        });
        let peaks = read(&store.peaks_file("p", "t", Class::Suite)).expect("peaks");
        assert_eq!(peaks.measured().len(), 20, "no sample was lost");
        assert_eq!(peaks.measured().iter().map(|m| m.peak).max(), Some(35));
    }

    #[test]
    fn fields_a_later_version_adds_survive_a_rewrite() {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(dir.path()).expect("store");
        let path = store.peaks_file("p", "t", Class::Edit);
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("folder");
        let later = r#"{"format":1,"runs":[{"at_ms":1,"peak":7,"cpu_usec":null,"wall_ms":2,"rss":9}],"note":"x"}"#;
        std::fs::write(&path, later).expect("write");
        store
            .record_run("p", "t", Class::Edit, m(8, 3))
            .expect("record");
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(
            text.contains(r#""rss":9"#) && text.contains(r#""note":"x""#),
            "{text}"
        );
        assert_eq!(
            store
                .estimate("p", "t", Class::Edit)
                .expect("estimate")
                .runs,
            2
        );
    }
}
