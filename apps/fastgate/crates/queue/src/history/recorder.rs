//! Optional Rust recorder memory is budgeted independently of the test verdict.

use super::{Class, Measured, Sample, Store, estimate, io, open_lock, push_sample, read};
use fastgate_home::flock::FileLock;
use std::path::{Path, PathBuf};

const MIB: u64 = 1 << 20;
const COLD_MULTIPLIER: u64 = 3;
const RUNNER_MARGIN: u64 = 256 * MIB;
const CAPPED_AT: &str = "recorder_capped_at";

/// The kernel's peak from the retired recorder child and whether it hit a hard limit.
#[derive(Debug, Clone, Copy, serde::Deserialize, serde::Serialize)]
pub struct RecorderPeak {
    pub bytes: u64,
    pub limit: u64,
    pub capped: bool,
}

/// A queue budget for one checkout's recorder. Its history never sizes the plain verdict.
pub struct RecorderBudget {
    path: PathBuf,
    requested_cap: Option<u64>,
}

impl Store {
    pub fn recorder_budget(
        &self,
        project: &str,
        checkout: &Path,
        target: &str,
    ) -> fastgate_diag::Result<RecorderBudget> {
        let checkout = checkout
            .to_str()
            .ok_or_else(|| bad(checkout, "the checkout path is not UTF-8"))?;
        let key = format!("rust-recorder-v1:{target}:{checkout}");
        let path = self.peaks_file(project, &key, Class::Suite);
        let mut peaks = read(&path)?.unwrap_or_default();
        for sample in &mut peaks.runs {
            if let Some(limit) = sample.rest.get(CAPPED_AT) {
                let limit = limit
                    .as_u64()
                    .filter(|limit| *limit > 0)
                    .ok_or_else(|| bad(&path, "invalid censored recorder peak"))?;
                sample.measured.peak = sample.measured.peak.max(limit);
            }
        }
        let samples: Vec<_> = peaks.runs.into_iter().map(|one| one.measured).collect();
        let requested_cap = estimate(&samples).map(|estimate| estimate.memory);
        Ok(RecorderBudget {
            path,
            requested_cap,
        })
    }
}

impl RecorderBudget {
    pub fn requested_cap(&self) -> Option<u64> {
        self.requested_cap
    }

    /// Cover a capped recorder and leave a quarter for the verdict and its scheduler.
    /// An unmeasured recorder starts above the ordinary grant, within live queue policy.
    pub fn preferred_grant(&self, ordinary: u64) -> u64 {
        self.requested_cap.map_or_else(
            || cold_recorder_grant(ordinary),
            |cap| {
                ordinary.max(
                    cap.saturating_add(cap.div_ceil(3))
                        .saturating_add(RUNNER_MARGIN),
                )
            },
        )
    }

    pub fn record(&self, peak: RecorderPeak) -> fastgate_diag::Result<()> {
        if peak.bytes == 0 || peak.limit == 0 || (!peak.capped && peak.bytes > peak.limit) {
            return Err(bad(&self.path, "invalid retired recorder peak or limit"));
        }
        let sample = Sample {
            measured: Measured {
                at_ms: crate::model::now_ms(),
                peak: peak.bytes,
                cpu_usec: None,
                wall_ms: 0,
            },
            temp_peaks: None,
            rest: if peak.capped {
                [(CAPPED_AT.into(), peak.limit.into())]
                    .into_iter()
                    .collect()
            } else {
                Default::default()
            },
        };
        // An optional measurement cannot block behind another writer.
        super::update_peaks_locked(&self.path, try_lock, |peaks| {
            push_sample(peaks, sample);
            Ok(true)
        })
    }
}

/// Scales with the ordinary budget and is capped at admission like any other request.
pub fn cold_recorder_grant(ordinary: u64) -> u64 {
    ordinary.saturating_mul(COLD_MULTIPLIER)
}

/// The largest safe recorder cap within all of the current cgroup limits.
pub fn recorder_room(room: u64) -> u64 {
    (room - room.div_ceil(4)) / MIB * MIB
}

fn try_lock(path: &Path) -> fastgate_diag::Result<FileLock> {
    FileLock::try_exclusive(open_lock(path)?)
        .map_err(|why| io(path, "locked", &std::io::Error::other(why.to_string())))
}

fn bad(path: &Path, why: &str) -> Box<fastgate_diag::Diagnostic> {
    io(path, "read or written", &std::io::Error::other(why))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Class;

    const GIB: u64 = 1 << 30;

    #[test]
    fn cold_and_measured_recorder_grants_leave_room_for_the_verdict() {
        let path = tempfile::tempdir().unwrap();
        let store = Store::at(&path.path().join("queue")).unwrap();
        let budget = || {
            store
                .recorder_budget("project", path.path(), "suite")
                .unwrap()
        };
        assert_eq!(budget().preferred_grant(4 * GIB), 12 * GIB);
        budget()
            .record(RecorderPeak {
                bytes: 6 * GIB,
                limit: 8 * GIB,
                capped: false,
            })
            .unwrap();
        let cap = budget().requested_cap().unwrap();
        assert_eq!(cap, 7 * GIB + GIB / 2);
        assert!(recorder_room(budget().preferred_grant(4 * GIB)) > cap);
        assert_eq!(
            store.estimate("project", "suite", Class::Suite).unwrap(),
            None
        );
    }

    #[test]
    fn the_optional_history_leaves_busy_or_damaged_files_intact() {
        let path = tempfile::tempdir().unwrap();
        let store = Store::at(&path.path().join("queue")).unwrap();
        let budget = || store.recorder_budget("project", path.path(), "suite");
        let original = budget().unwrap();
        let peak = RecorderPeak {
            bytes: GIB,
            limit: 2 * GIB,
            capped: false,
        };
        original.record(peak).unwrap();
        let before = std::fs::read(&original.path).unwrap();
        let busy = try_lock(&original.path.with_extension("lock")).unwrap();
        assert!(original.record(peak).is_err());
        assert_eq!(std::fs::read(&original.path).unwrap(), before);
        drop(busy);
        std::fs::write(&original.path, b"damaged").unwrap();
        assert!(budget().is_err());
        assert!(original.record(peak).is_err());
        assert_eq!(std::fs::read(&original.path).unwrap(), b"damaged");
    }

    #[test]
    fn capped_peak_increases_the_next_cap_and_does_not_size_other_checkouts() {
        let path = tempfile::tempdir().unwrap();
        let store = Store::at(&path.path().join("queue")).unwrap();
        let budget = || {
            store
                .recorder_budget("project", path.path(), "suite")
                .unwrap()
        };
        budget()
            .record(RecorderPeak {
                bytes: 3 * GIB,
                limit: 4 * GIB,
                capped: true,
            })
            .unwrap();
        assert_eq!(budget().requested_cap(), Some(5 * GIB));
        assert_eq!(
            store
                .recorder_budget("project", &path.path().join("other"), "suite")
                .unwrap()
                .requested_cap(),
            None
        );
        assert!(
            budget()
                .record(RecorderPeak {
                    bytes: 0,
                    limit: 4 * GIB,
                    capped: false
                })
                .is_err()
        );
    }
}
