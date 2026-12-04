//! What recent runs of a target measured: their peak memory, CPU time and wall time. The queue
//! estimates a run's memory from its target's recent peaks, and how long a lease will last from
//! its recent wall times. A file per project, target and class keeps the last runs, newest last:
//! a one-test edit run of a target needs far less than its suite.
//!
//! Every update holds the file's own lock from the read to the rename, so two runs that finish at
//! once both keep their sample, and the largest peak is never lost. A run's fields that a later
//! version adds survive a rewrite by this one. A file that cannot be read, or is in another format,
//! is an error and stays as it is: only a missing one starts a history afresh.

use crate::Request;
use crate::bounded_io::MAX_BYTES;
use crate::launch::{Ended, Finished, TempUsage};
use crate::model::{Class, FORMAT, TempLimits};
use crate::store::{Store, io, make_dir, read_small};
use fastgate_diag::{Diagnostic, codes::queue as code};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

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

impl Measured {
    /// Use the exact retired scope's high-water counter, which also sees peaks between polls.
    pub fn at_kernel_peak(finished: &Finished) -> Option<Self> {
        let peak = finished.kernel_memory_peak?;
        let mut sample = finished.measured.unwrap_or_else(|| Self {
            at_ms: crate::model::now_ms(),
            peak,
            cpu_usec: None,
            wall_ms: finished.wall_ms,
        });
        sample.peak = sample.peak.max(peak);
        Some(sample)
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Peaks {
    format: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    output: Option<(u64, u64)>,
    /// A ceiling-funded sample establishes a floor that warm runs cannot erase.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rebuild_peak: Option<NonZeroU64>,
    /// A verified cap is a lower bound, never a measured peak.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    censored_cap: Option<NonZeroU64>,
    /// The largest complete measurements of the two temporary roots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    temp_peak: Option<TempLimits>,
    /// Each run as it was written, so a field this version does not know is kept.
    runs: Vec<Sample>,
    #[serde(flatten)]
    rest: Map<String, Value>,
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

impl Peaks {
    fn temp_peak(&self) -> Option<TempLimits> {
        self.temp_peak
            .into_iter()
            .chain(self.runs.iter().filter_map(|sample| sample.temp_peaks))
            .reduce(TempLimits::max)
    }
}

/// Observation awaiting verification of the worker's complete result.
pub struct MeasuredRun(Sample);

impl MeasuredRun {
    pub fn exited(finished: &Finished) -> Option<Self> {
        Self::exited_with(finished, 0)
    }

    /// Sample a retired worker that used a verified result protocol with its own success exit.
    pub fn exited_with(finished: &Finished, code: i32) -> Option<Self> {
        Self::exited_sample(finished, code, finished.measured)
    }

    pub fn exited_at_kernel_peak(finished: &Finished) -> Option<Self> {
        Self::exited_sample(finished, 0, Measured::at_kernel_peak(finished))
    }

    fn exited_sample(finished: &Finished, code: i32, measured: Option<Measured>) -> Option<Self> {
        let Ended::Exited(status) = finished.ended else {
            return None;
        };
        if status.code() != Some(code) || finished.left != 0 || finished.memory_censored() {
            return None;
        }
        Some(Self(Sample {
            measured: measured.filter(|sample| sample.peak != 0)?,
            temp_peaks: finished.temp.as_ref().and_then(TempUsage::complete_peaks),
            rest: Map::new(),
        }))
    }
}

/// A smaller estimated grant gets one replay only for a proved stop at its own hard cap.
pub fn retry_at_ceiling(finished: &Finished, attempted: u64, ceiling: u64) -> Option<u64> {
    (attempted < ceiling
        && finished.hard_memory_limit
        && !matches!(finished.ended, Ended::Exited(status) if status.success()))
    .then_some(ceiling)
}

/// A frozen read of one exact workload's history. A limit stop clears the
/// recent samples and advances the revision, fencing observations from earlier grants.
/// The rebuild floor remains available once a ceiling-funded recovery adds a fresh sample.
pub struct WorkloadHistory {
    path: PathBuf,
    peaks: Peaks,
}

impl WorkloadHistory {
    pub fn estimate(&self) -> Option<Estimate> {
        let samples: Vec<_> = self
            .peaks
            .runs
            .iter()
            .map(|sample| sample.measured)
            .collect();
        let mut projection = estimate(&samples)?;
        if let Some(peak) = self.peaks.rebuild_peak {
            projection.memory = projection.memory.max(round_mib(with_headroom(peak.get())));
        }
        if let Some(floor) = self.censored_memory_floor() {
            projection.memory = projection.memory.max(floor);
        }
        let temp = self.peaks.temp_peak();
        if let Some(peak) = temp {
            // The independent file sample can see a burst between cgroup polls.
            let memory_floor = with_headroom(peak.tmpdir.max(peak.scratch));
            projection.memory = projection.memory.max(round_mib(memory_floor));
        }
        if self
            .peaks
            .runs
            .iter()
            .all(|sample| sample.temp_peaks.is_some())
        {
            projection.temp = temp;
        }
        Some(projection)
    }

    /// Rebuild-cap sizing starts after a successful ceiling-funded run.
    pub fn rebuild_estimate(&self) -> Option<Estimate> {
        self.peaks.rebuild_peak.and_then(|_| self.estimate())
    }

    /// Resource evidence independent of whether recent completed timings exist.
    pub fn censored_memory_floor(&self) -> Option<u64> {
        self.peaks
            .censored_cap
            .map(|cap| round_mib(with_headroom(cap.get())))
    }

    pub fn record_pass(
        &self,
        measured: MeasuredRun,
        output: Option<(u64, u64)>,
    ) -> fastgate_diag::Result<()> {
        self.record_success(measured, output, false)
    }

    /// Keep the highest measured peak after a compile-capable workload proves its ceiling run.
    pub fn record_rebuild_pass(&self, measured: MeasuredRun) -> fastgate_diag::Result<()> {
        self.record_success(measured, None, true)
    }

    /// A reduced grant can update history without proving a rebuild floor for the declared cap.
    pub fn record_compile_pass(
        &self,
        measured: MeasuredRun,
        at_ceiling: bool,
    ) -> fastgate_diag::Result<()> {
        if at_ceiling {
            self.record_rebuild_pass(measured)
        } else {
            self.record_pass(measured, None)
        }
    }

    fn record_success(
        &self,
        measured: MeasuredRun,
        output: Option<(u64, u64)>,
        rebuild: bool,
    ) -> fastgate_diag::Result<()> {
        self.update(|peaks| {
            if rebuild && peaks.rebuild_peak.is_none() {
                peaks.rebuild_peak = peaks
                    .runs
                    .iter()
                    .chain(std::iter::once(&measured.0))
                    .filter_map(|sample| NonZeroU64::new(sample.measured.peak))
                    .max();
            }
            push_sample(peaks, measured.0);
            if let Some((disk, ram)) = output {
                let (old_disk, old_ram) = peaks.output.unwrap_or_default();
                peaks.output = Some((old_disk.max(disk), old_ram.max(ram)));
            }
            Ok(())
        })
    }

    pub fn invalidate(&self) -> fastgate_diag::Result<()> {
        if self.peaks.runs.is_empty() && self.peaks.output.is_none() {
            return Ok(());
        }
        self.update(|peaks| self.clear_samples(peaks))
    }

    /// Remember the actual saturated grant, even when another worker updated the history.
    pub fn record_censored_cap(&self, grant: u64) -> fastgate_diag::Result<()> {
        let Some(cap) = NonZeroU64::new(grant) else {
            return Ok(());
        };
        update_peaks(&self.path, |peaks| {
            if peaks.censored_cap.is_some_and(|previous| previous >= cap) {
                return Ok(false);
            }
            self.clear_samples(peaks)?;
            peaks.censored_cap = Some(cap);
            Ok(true)
        })
    }

    fn clear_samples(&self, peaks: &mut Peaks) -> fastgate_diag::Result<()> {
        peaks.revision = peaks.revision.checked_add(1).ok_or_else(|| {
            io(
                &self.path,
                "invalidated",
                &std::io::Error::other("history revision exhausted"),
            )
        })?;
        peaks.temp_peak = peaks.temp_peak();
        peaks.runs.clear();
        peaks.output = None;
        Ok(())
    }

    pub fn output_budgets(&self, cold: std::num::NonZeroU64) -> (std::num::NonZeroU64, u64) {
        let (disk, ram) = self.peaks.output.unwrap_or_default();
        (
            std::num::NonZeroU64::new(with_headroom(disk)).unwrap_or(cold),
            std::num::NonZeroU64::new(with_headroom(ram))
                .unwrap_or(cold)
                .get(),
        )
    }

    fn update(
        &self,
        change: impl FnOnce(&mut Peaks) -> fastgate_diag::Result<()>,
    ) -> fastgate_diag::Result<()> {
        update_peaks(&self.path, |peaks| {
            if peaks.revision != self.peaks.revision {
                return Ok(false);
            }
            change(peaks)?;
            Ok(true)
        })
    }
}

/// Validate the v1 fields even when a writer has added fields we need to preserve.
#[derive(Debug, Serialize, Deserialize)]
struct Sample {
    #[serde(flatten)]
    measured: Measured,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    temp_peaks: Option<TempLimits>,
    #[serde(flatten)]
    rest: Map<String, Value>,
}

/// What the history says about a target's next run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Estimate {
    /// The highest recent peak, plus its spread or a quarter, rounded up to a MiB.
    pub memory: u64,
    /// The median recent wall time.
    pub wall_ms: u64,
    /// How many runs it is drawn from.
    pub runs: usize,
    #[serde(skip)]
    temp: Option<TempLimits>,
}

impl Estimate {
    /// Apply headroom without exceeding the declared cap or dropping below the small-job floor.
    pub fn bounded_memory(self, declared: u64) -> u64 {
        self.memory.max(256 << 20).min(declared)
    }

    /// Apply the same measured forecast to RAM and both temporary areas.
    pub fn apply(self, request: &mut Request, minimum_memory: u64) {
        let ceiling = request.ask.memory;
        let memory = self
            .bounded_memory(ceiling)
            .max(minimum_memory.min(ceiling));
        let cold = TempLimits::for_memory(ceiling);
        let temp = self.temp.map_or(cold, |peaks| {
            let learned = TempLimits {
                tmpdir: round_mib(with_headroom(peaks.tmpdir)),
                scratch: round_mib(with_headroom(peaks.scratch)),
            }
            .max(TempLimits::for_memory(memory));
            TempLimits {
                tmpdir: learned.tmpdir.min(cold.tmpdir),
                scratch: learned.scratch.min(cold.scratch),
            }
        });
        // The memory sample already counts charged tmpfs pages. The whole job
        // still has one memory reservation for both temporary roots.
        request.ask.memory = memory;
        request.ask.temp.get_or_insert(temp);
        request.expected_ms = Some(self.wall_ms);
    }
}

impl Store {
    /// Adds one measured run of `target` in `project`, of `class`, under the file's lock.
    pub fn record_run(
        &self,
        project: &str,
        target: &str,
        class: Class,
        m: Measured,
    ) -> fastgate_diag::Result<()> {
        self.record_sample(project, target, class, m, None)
    }

    /// Record actual peaks only after the payload exits and the tree retires.
    pub fn record_finished_run(
        &self,
        project: &str,
        target: &str,
        class: Class,
        finished: &Finished,
    ) -> fastgate_diag::Result<()> {
        let Some(measured) = finished.measured.filter(|_| {
            matches!(finished.ended, Ended::Exited(_))
                && finished.left == 0
                && !finished.memory_censored()
        }) else {
            return Ok(());
        };
        let temp_peaks = finished.temp.as_ref().and_then(TempUsage::complete_peaks);
        self.record_sample(project, target, class, measured, temp_peaks)
    }

    fn record_sample(
        &self,
        project: &str,
        target: &str,
        class: Class,
        m: Measured,
        temp_peaks: Option<TempLimits>,
    ) -> fastgate_diag::Result<()> {
        let path = self.peaks_file(project, target, class);
        if m.peak == 0 {
            return Err(io(
                &path,
                "written",
                &std::io::Error::other("zero is not a measured peak"),
            ));
        }
        update_peaks(&path, |peaks| {
            push_sample(
                peaks,
                Sample {
                    measured: m,
                    temp_peaks,
                    rest: Map::new(),
                },
            );
            Ok(true)
        })
    }

    pub fn workload_history(
        &self,
        project: &str,
        target: &str,
        class: Class,
    ) -> fastgate_diag::Result<WorkloadHistory> {
        let path = self.peaks_file(project, target, class);
        let peaks = read(&path)?.unwrap_or_default();
        Ok(WorkloadHistory { path, peaks })
    }

    /// The estimate for the next run of `target` of `class`, or `None` before its first measured
    /// run. A history that cannot be read is an error, never "no runs yet".
    pub fn estimate(
        &self,
        project: &str,
        target: &str,
        class: Class,
    ) -> fastgate_diag::Result<Option<Estimate>> {
        Ok(self.workload_history(project, target, class)?.estimate())
    }

    fn peaks_file(&self, project: &str, target: &str, class: Class) -> PathBuf {
        let class = match class {
            Class::Edit => "edit",
            Class::Suite => "suite",
            Class::Speculative => "speculative",
        };
        self.dir("peaks")
            .join(safe(project))
            .join(format!("{}.{class}.json", safe(target)))
    }
}

fn push_sample(peaks: &mut Peaks, sample: Sample) {
    if peaks.rebuild_peak.is_some() {
        peaks.rebuild_peak = peaks
            .rebuild_peak
            .max(NonZeroU64::new(sample.measured.peak));
    }
    peaks.temp_peak = peaks
        .temp_peak()
        .into_iter()
        .chain(sample.temp_peaks)
        .reduce(TempLimits::max);
    peaks.runs.push(sample);
    let excess = peaks.runs.len().saturating_sub(KEEP);
    peaks.runs.drain(..excess);
}

fn update_peaks(
    path: &Path,
    change: impl FnOnce(&mut Peaks) -> fastgate_diag::Result<bool>,
) -> fastgate_diag::Result<()> {
    make_dir(path.parent().unwrap_or(path))?;
    let _lock = lock(&path.with_extension("lock"))?;
    let mut peaks = read(path)?.unwrap_or_default();
    if !change(&mut peaks)? {
        return Ok(());
    }
    peaks.format = FORMAT;
    let tmp = temp_beside(path);
    let text = encode(path, &mut peaks)?;
    std::fs::write(&tmp, text).map_err(|e| io(&tmp, "written", &e))?;
    std::fs::rename(&tmp, path).map_err(|e| io(&tmp, "written", &e))
}

/// Keep the newest sample and the file's own fields. If they cannot fit, keep the previous file.
fn encode(path: &Path, peaks: &mut Peaks) -> fastgate_diag::Result<Vec<u8>> {
    loop {
        let bytes = serde_json::to_vec(peaks).map_err(|e| io(path, "written", &e.into()))?;
        if bytes.len() <= MAX_BYTES {
            return Ok(bytes);
        }
        if peaks.runs.len() <= 1 {
            return Err(io(
                path,
                "written",
                &std::io::Error::other("history exceeds 1 MiB"),
            ));
        }
        peaks.runs.remove(0);
    }
}

/// Takes the lock at `path`, made if missing, waiting for it. Never through a link.
fn lock(path: &Path) -> fastgate_diag::Result<fastgate_home::flock::FileLock> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(path)
        .map_err(|e| io(path, "opened", &e))?;
    fastgate_home::flock::FileLock::exclusive(file).map_err(|e| io(path, "locked", &e))
}

/// A temporary file beside `path` that no other write uses: this process's ID and a count of its
/// own writes, after the target file's own name.
fn temp_beside(path: &Path) -> PathBuf {
    static WRITES: AtomicU64 = AtomicU64::new(0);
    let n = WRITES.fetch_add(1, Ordering::Relaxed);
    let name = path
        .file_name()
        .map_or("peaks".into(), |n| n.to_string_lossy());
    path.with_file_name(format!(".{name}.{}-{n}.new", std::process::id()))
}

/// The history at `path`; `None` only when there is no file.
fn read(path: &Path) -> fastgate_diag::Result<Option<Peaks>> {
    let Some(bytes) = read_small(path)? else {
        return Ok(None);
    };
    let bad = |why: String| {
        Box::new(Diagnostic::error(
            &code::UNREADABLE_ENTRY,
            format!(
                "{} cannot be read: {why}; it is kept as it is",
                path.display()
            ),
        ))
    };
    let peaks: Peaks = serde_json::from_slice(&bytes).map_err(|e| bad(e.to_string()))?;
    if peaks.format != FORMAT {
        return Err(bad(format!("it is in format {}", peaks.format)));
    }
    if peaks.runs.iter().any(|s| s.measured.peak == 0) {
        return Err(bad("zero is not a measured peak".into()));
    }
    Ok(Some(peaks))
}

/// The estimate from these runs, or `None` for none.
pub fn estimate(runs: &[Measured]) -> Option<Estimate> {
    let top = runs.iter().map(|m| m.peak).max()?;
    let low = runs.iter().map(|m| m.peak).min()?;
    let memory = round_mib(top.saturating_add((top - low).max(top / 4)));
    let mut walls: Vec<u64> = runs.iter().map(|m| m.wall_ms).collect();
    walls.sort_unstable();
    Some(Estimate {
        memory,
        wall_ms: walls[walls.len() / 2],
        runs: runs.len(),
        temp: None,
    })
}

fn round_mib(bytes: u64) -> u64 {
    let mib = 1u64 << 20;
    bytes.div_ceil(mib).saturating_mul(mib)
}

fn with_headroom(bytes: u64) -> u64 {
    bytes.saturating_add(bytes.div_ceil(4))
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
mod rebuild_tests;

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
    fn unmeasured_temporary_peaks_still_preserve_the_memory_forecast() {
        use std::os::unix::process::ExitStatusExt;
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path()).unwrap();
        let finished = Finished {
            ended: Ended::Exited(std::process::ExitStatus::from_raw(0)),
            wall_ms: 2,
            payload_timing: None,
            measured: Some(m(64 << 20, 2)),
            left: 0,
            warnings: Vec::new(),
            cap_at_peak: None,
            hard_memory_limit: false,
            memory_max_events: 0,
            payload_status: None,
            kernel_memory_peak: None,
            handoff_wait: None,
            temp: TempUsage::from_line(concat!(
                "0 1024 8192 1073741824 268435456 ",
                r#"[{"kind":"tmpdir","root":"/tmp/root","first_unreadable_path":"/tmp/root/private","charged_bytes":4294967296,"charge_source":"memory_max"}]"#,
            )),
            unmeasured: None,
        };
        assert!(finished.temp.as_ref().unwrap().has_unmeasured_root());
        let sample = MeasuredRun::exited(&finished).unwrap().0;
        assert_eq!(sample.measured, finished.measured.unwrap());
        assert!(sample.temp_peaks.is_none());
        store
            .record_finished_run("p", "part", Class::Suite, &finished)
            .unwrap();
        let history = store.workload_history("p", "part", Class::Suite).unwrap();
        assert_eq!(history.peaks.runs.len(), 1);
        assert!(history.peaks.runs[0].temp_peaks.is_none());
        let estimate = store.estimate("p", "part", Class::Suite).unwrap().unwrap();
        assert_eq!(estimate.memory, 80 << 20);
        assert_eq!(estimate.temp, None);
    }

    #[test]
    fn a_complete_temporary_peak_survives_warm_samples_and_invalidation() {
        let peak = TempLimits {
            tmpdir: 384 << 20,
            scratch: 2 << 20,
        };
        let warm = TempLimits {
            tmpdir: 2 << 20,
            scratch: 1 << 20,
        };
        let sample = |temp| Sample {
            measured: m(120 << 20, 100),
            temp_peaks: Some(temp),
            rest: Map::new(),
        };
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path()).unwrap();
        let history = || store.workload_history("p", "part", Class::Suite).unwrap();
        // Older history files have per-run peaks without the retained field.
        update_peaks(&history().path, |peaks| {
            peaks.runs.push(sample(peak));
            Ok(true)
        })
        .unwrap();
        for _ in 0..KEEP {
            history()
                .record_pass(MeasuredRun(sample(warm)), None)
                .unwrap();
        }
        let estimate = history().estimate().unwrap();
        assert_eq!(estimate.temp, Some(peak));
        assert_eq!(estimate.bounded_memory(1 << 30), 480 << 20);
        history().invalidate().unwrap();
        history()
            .record_pass(MeasuredRun(sample(warm)), None)
            .unwrap();
        assert_eq!(history().estimate().unwrap().temp, Some(peak));
    }

    #[test]
    fn an_invalidated_grant_cannot_restore_its_limits_with_a_late_observation() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path()).unwrap();
        let load = || {
            store
                .workload_history("p", "prepare", Class::Suite)
                .unwrap()
        };
        let measured = || {
            MeasuredRun(Sample {
                measured: m(100, 1),
                temp_peaks: None,
                rest: Map::new(),
            })
        };
        let cold = std::num::NonZeroU64::new(4096).unwrap();
        load().record_pass(measured(), Some((512, 768))).unwrap();
        let old = load();
        let late = load();
        assert_ne!(old.output_budgets(cold), (cold, cold.get()));
        old.invalidate().unwrap();
        late.record_pass(measured(), Some((512, 768))).unwrap();
        assert_eq!(load().output_budgets(cold), (cold, cold.get()));
        assert!(
            store
                .estimate("p", "prepare", Class::Suite)
                .unwrap()
                .is_none()
        );
        load().record_pass(measured(), Some((1024, 1536))).unwrap();
        assert_eq!(load().output_budgets(cold).0.get(), 1280);
    }

    #[test]
    fn an_invalid_sample_is_neither_skipped_nor_overwritten() {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(&dir.path().join("queue")).expect("store");
        let path = store.peaks_file("p", "t", Class::Edit);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("history dir");
        let text = br#"{"format":1,"runs":[{"at_ms":1,"peak":"bad","wall_ms":3}]}"#;
        std::fs::write(&path, text).expect("damaged sample");
        let d = store
            .estimate("p", "t", Class::Edit)
            .expect_err("invalid v1 sample");
        assert_eq!(d.code.id, code::UNREADABLE_ENTRY.id);
        assert!(store.record_run("p", "t", Class::Edit, m(2, 3)).is_err());
        assert_eq!(std::fs::read(path).expect("history"), text);
    }

    #[test]
    fn the_estimate_funds_the_observed_spread_and_keeps_the_median_time() {
        let mib = 1 << 20;
        let e = estimate(&[m(100 * mib, 10), m(400 * mib, 30), m(200 * mib, 20)]).expect("some");
        assert_eq!(e.memory, 700 * mib);
        assert_eq!(e.wall_ms, 20);
        assert_eq!(estimate(&[]), None);
        assert_eq!(estimate(&[m(400 * mib, 30)]).unwrap().memory, 500 * mib);
        assert_eq!(
            estimate(&[m(400 * mib, 30), m(396 * mib, 10)])
                .unwrap()
                .memory,
            500 * mib
        );
    }

    #[test]
    fn a_target_keeps_its_last_runs_per_class() {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(dir.path()).expect("store");
        for i in 0..(KEEP as u64 + 5) {
            store
                .record_run("p", "a/b c", Class::Suite, m(i + 1, i))
                .expect("record");
        }
        let e = store
            .estimate("p", "a/b c", Class::Suite)
            .expect("reads")
            .expect("estimate");
        assert_eq!(e.runs, KEEP);
        assert!(
            store
                .estimate("p", "other", Class::Suite)
                .expect("reads")
                .is_none()
        );
        assert!(
            store
                .estimate("p", "a/b c", Class::Edit)
                .expect("reads")
                .is_none(),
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
        let peaks = read(&store.peaks_file("p", "t", Class::Suite))
            .expect("reads")
            .expect("peaks");
        assert_eq!(peaks.runs.len(), 20, "no sample was lost");
        assert_eq!(peaks.runs.iter().map(|s| s.measured.peak).max(), Some(35));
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
                .expect("reads")
                .expect("estimate")
                .runs,
            2
        );
    }

    #[test]
    fn history_updates_stay_readable_at_the_byte_limit() {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(dir.path()).expect("store");
        let path = store.peaks_file("p", "t", Class::Edit);
        std::fs::create_dir_all(path.parent().expect("folder")).expect("folder");
        let sample = r#"{"at_ms":1,"peak":7,"cpu_usec":null,"wall_ms":2}"#;
        let write = |a: &str, b: &str| {
            let text = format!("{a}{}{b}", "x".repeat(MAX_BYTES - a.len() - b.len()));
            std::fs::write(&path, &text).expect("write near-limit history");
            text
        };

        let start = r#"{"format":1,"note":"keep","runs":[{"extension":""#;
        let tail = format!(r#"",{}]}}"#, &sample[1..]);
        write(start, &tail);
        store
            .record_run("p", "t", Class::Edit, m(8, 3))
            .expect("compact");
        let compact = read(&path).expect("read").expect("history");
        assert_eq!(compact.runs.len(), 1);
        assert_eq!(compact.runs[0].measured.peak, 8);
        assert_eq!(compact.rest["note"], "keep");

        let before = write(r#"{"format":1,"runs":[],"note":""#, r#""}"#);
        store
            .record_run("p", "t", Class::Edit, m(8, 3))
            .expect_err("extension leaves no room");
        assert_eq!(
            std::fs::read_to_string(&path).expect("preserved history"),
            before
        );
    }

    #[test]
    fn a_history_that_cannot_be_read_is_kept_and_is_an_error() {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(dir.path()).expect("store");
        let path = store.peaks_file("p", "t", Class::Suite);
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("folder");
        for text in ["{torn", r#"{"format":2,"runs":[]}"#] {
            std::fs::write(&path, text).expect("write");
            assert!(
                store.record_run("p", "t", Class::Suite, m(1, 1)).is_err(),
                "{text}"
            );
            assert_eq!(std::fs::read_to_string(&path).expect("read"), text, "kept");
        }
    }

    #[test]
    fn writes_to_different_targets_at_once_never_share_a_temporary_file() {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(dir.path()).expect("store");
        std::thread::scope(|s| {
            for t in 0..8u64 {
                let store = &store;
                s.spawn(move || {
                    for _ in 0..KEEP {
                        store
                            .record_run("p", &format!("t{t}"), Class::Suite, m(t + 1, 1))
                            .expect("record");
                    }
                });
            }
        });
        for t in 0..8u64 {
            let peaks = read(&store.peaks_file("p", &format!("t{t}"), Class::Suite))
                .expect("reads")
                .expect("peaks");
            let mine: Vec<u64> = peaks.runs.iter().map(|s| s.measured.peak).collect();
            assert_eq!(
                mine,
                vec![t + 1; KEEP],
                "target t{t} holds only its own runs"
            );
        }
    }
}

impl Store {
    /// Resolve the storage budget for a named output producer in this fastgate home.
    pub fn output_budget(
        &self,
        project: &str,
        target: &str,
        configured: Option<std::num::NonZeroU64>,
    ) -> fastgate_diag::Result<std::num::NonZeroU64> {
        output_budget(
            &self.output_peak_file(project, target, "output-bytes"),
            target,
            configured,
        )
    }

    /// Resolve provider RAM independently from allocated storage.
    pub fn output_provider_budget(
        &self,
        project: &str,
        target: &str,
        configured: Option<std::num::NonZeroU64>,
    ) -> fastgate_diag::Result<std::num::NonZeroU64> {
        output_budget(
            &self.output_peak_file(project, target, "output-provider-ram"),
            target,
            configured,
        )
    }

    pub(crate) fn remember_output_peaks(
        &self,
        project: &str,
        target: &str,
        peak: u64,
        provider_ram: u64,
    ) -> fastgate_diag::Result<()> {
        remember_output_peak(
            &self.output_peak_file(project, target, "output-bytes"),
            peak,
        )?;
        remember_output_peak(
            &self.output_peak_file(project, target, "output-provider-ram"),
            provider_ram,
        )
    }

    fn output_peak_file(&self, project: &str, target: &str, measurement: &str) -> PathBuf {
        self.dir("peaks")
            .join(safe(project))
            .join(format!("{}.{measurement}.json", safe(target)))
    }
}

fn output_budget(
    path: &Path,
    target: &str,
    configured: Option<std::num::NonZeroU64>,
) -> fastgate_diag::Result<std::num::NonZeroU64> {
    read_output_peak(path)?
        .and_then(|peak| {
            // Filesystem allocation and archive lengths can drift between runs.
            std::num::NonZeroU64::new(with_headroom(peak.get()))
        })
        .or(configured)
        .ok_or_else(|| {
            Diagnostic::error(
                &code::COMMAND_NOT_RUN,
                format!("output for {target} needs a measured peak or a project-declared budget"),
            )
            .into()
        })
}

fn remember_output_peak(path: &Path, peak: u64) -> fastgate_diag::Result<()> {
    let Some(peak) = std::num::NonZeroU64::new(peak) else {
        return Ok(());
    };
    make_dir(path.parent().expect("peak file has a directory"))?;
    let _lock = lock(&path.with_extension("lock"))?;
    if read_output_peak(path)?.is_some_and(|value| value >= peak) {
        return Ok(());
    }
    let bytes = serde_json::to_vec(&peak).map_err(|e| io(path, "written", &e.into()))?;
    match fastgate_home::atomic::write(path, &bytes)? {
        fastgate_home::atomic::Written::Durable => Ok(()),
        fastgate_home::atomic::Written::DurabilityUnknown(e) => Err(io(path, "synced", &e)),
    }
}

fn read_output_peak(path: &Path) -> fastgate_diag::Result<Option<std::num::NonZeroU64>> {
    read_small(path)?
        .map(|bytes| serde_json::from_slice(&bytes).map_err(|e| io(path, "read", &e.into())))
        .transpose()
}

#[cfg(test)]
mod output_peak_tests {
    use super::*;
    use std::num::NonZeroU64;

    #[test]
    fn the_home_peak_takes_precedence_and_missing_budget_refuses() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path()).unwrap();
        assert!(store.output_budget("project", "prepare", None).is_err());
        let configured = NonZeroU64::new(1 << 20).unwrap();
        assert_eq!(
            store
                .output_budget("project", "prepare", Some(configured))
                .unwrap(),
            configured
        );
        store
            .remember_output_peaks("project", "prepare", 64 << 10, 0)
            .unwrap();
        assert_eq!(
            store
                .output_budget("project", "prepare", Some(configured))
                .unwrap()
                .get(),
            80 << 10
        );
        assert_eq!(
            store
                .output_provider_budget("project", "prepare", Some(configured))
                .unwrap(),
            configured,
            "legacy disk-only history cannot size the provider's RAM",
        );
    }
}
