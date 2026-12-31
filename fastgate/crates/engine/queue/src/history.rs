//! What recent runs of a target measured: their peak memory, CPU time and wall time. The queue
//! estimates a run's memory from its target's recent peaks, and how long a lease will last from
//! its recent wall times. A file per project, target and class keeps the last runs, newest last:
//! a one-test edit run of a target needs far less than its suite.
//!
//! Every update holds the file's own lock from the read to the rename, so two runs that finish at
//! once both keep their sample, and the largest peak is never lost. A run's fields that a later
//! version adds survive a rewrite by this one. A file that cannot be read, or is in another format,
//! is an error and stays as it is: only a missing one starts a history afresh.

use crate::launch::{Ended, Finished};
use crate::store::{Store, io, make_dir, read_small};
use fastgate_base::bounded_io::MAX_BYTES;
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_schedule::model::{Class, FORMAT, Pace};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

mod builds;
mod need;
mod service;
mod width;
pub use service::service_budget_in;

pub use width::TooWide;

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
            at_ms: fastgate_base::time::now_ms(),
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
    /// The largest hard cap a run was stopped at, until a complete run shows what it needs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stopped_at: Option<u64>,
    /// A run was stopped at its cap. Unlike [`Self::stopped_at`] this never ends.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    was_stopped: bool,
    /// A run was stopped at its cap and had borrowed threads. This never ends.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    stopped_on_loan: bool,
    /// The last run that was stopped at its cap with all the memory it may have.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    too_wide: Option<TooWide>,
    /// Each run as it was written, so a field this version does not know is kept.
    runs: Vec<Sample>,
    /// A service has its own window for each consuming check.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    checks: std::collections::BTreeMap<String, service::Check>,
    #[serde(flatten)]
    rest: Map<String, Value>,
}

/// Observation awaiting verification of the worker's complete result.
#[derive(Clone)]
pub struct MeasuredRun(Sample);

impl MeasuredRun {
    pub fn exited(finished: &Finished) -> Option<Self> {
        Self::exited_with(finished, 0)
    }

    /// Sample a retired worker that used a verified result protocol with its own success exit.
    pub fn exited_with(finished: &Finished, code: i32) -> Option<Self> {
        Self::exited_sample(finished, code, finished.measured)
    }

    /// Sample a worker that judged its whole selection and exited `code`, at the kernel's peak
    /// where it kept one. A run with failed tests used its memory as any other.
    pub fn judged(finished: &Finished, code: i32) -> Option<Self> {
        let measured = Measured::at_kernel_peak(finished).or(finished.measured);
        Self::exited_sample(finished, code, measured)
    }

    /// The sample as if the run had only its own memory. On a loan it did more at once than it has to,
    /// so what it used of the loan is nothing that the next run has to wait for.
    #[must_use]
    pub fn without_loan(mut self, lease: &crate::Lease) -> Self {
        if lease.raises() {
            let own = lease.most_memory();
            self.0.measured.peak = self.0.measured.peak.min(own);
            self.0.used = self.0.used.map(|used| used.min(own));
        }
        self
    }

    /// The sample with the threads that the run started on.
    #[must_use]
    pub fn started_on(mut self, threads: u32) -> Self {
        self.0.width = Some(threads);
        self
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
            used: finished.measured.map(|sample| sample.peak),
            threads: None,
            width: None,
            rest: Map::new(),
        }))
    }
}

/// Observations for one exact workload.
pub struct WorkloadHistory {
    path: PathBuf,
    peaks: Peaks,
}

impl WorkloadHistory {
    /// Highest whole-scope measurement kept for this workload, including file cache.
    pub fn highest_peak(&self) -> Option<u64> {
        self.peaks.runs.iter().map(|run| run.measured.peak).max()
    }

    /// The median recent wall time, or `None` before the first measured run.
    pub fn usual_ms(&self) -> Option<u64> {
        let runs = self.peaks.runs.iter().map(|sample| sample.measured);
        let mut walls: Vec<u64> = runs.map(|run| run.wall_ms).collect();
        walls.sort_unstable();
        walls.get(walls.len() / 2).copied()
    }

    /// How fast the next run goes: it can keep as many threads busy as the busiest of the recent
    /// runs, and takes the time of the last one. The busiest run is often a cold build, which takes
    /// many times as long as the runs after it. A last run on fewer threads would have taken less on
    /// all that it can use.
    pub fn pace(&self) -> Option<Pace> {
        let runs = self.peaks.runs.iter().map(|sample| sample.measured);
        let busiest = runs
            .filter_map(|run| Pace::new(run.wall_ms, run.cpu_usec?))
            .max_by_key(|pace| pace.millithreads)?;
        let last = self.peaks.runs.last()?;
        let had = last
            .width
            .map_or(u64::MAX, |width| u64::from(width) * 1_000);
        let all = u64::from(busiest.millithreads);
        let wall_ms = last.measured.wall_ms.saturating_mul(had.min(all)) / all;
        Some(Pace { wall_ms, ..busiest })
    }

    pub fn record_pass(&self, measured: MeasuredRun) -> fastgate_diag::Result<()> {
        update_peaks(&self.path, |peaks| {
            push_sample(peaks, measured.0, KEEP);
        })
    }

    /// Records a run that passed. A history that cannot be written only warns.
    pub fn learn(&self, measured: MeasuredRun) -> Option<Diagnostic> {
        let error = self.record_pass(measured).err()?;
        Some(Diagnostic::warning(&code::NOT_MEASURED, error.cause))
    }
}

/// Validate the v1 fields even when a writer has added fields we need to preserve.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Sample {
    #[serde(flatten)]
    measured: Measured,
    /// The peak without the file cache the kernel can drop, when the run's use was sampled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    used: Option<u64>,
    /// The threads the run was granted, when it did all of its work fresh. It may have used more
    /// for a time, which only makes the memory for each of them look larger.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    threads: Option<u32>,
    /// The threads that the run started on, whatever work it had.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    width: Option<u32>,
    #[serde(flatten)]
    rest: Map<String, Value>,
}

impl Store {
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

    fn peaks_file(&self, project: &str, target: &str, class: Class) -> PathBuf {
        let class = class.name();
        let kind = fastgate_exec::isolation::host::peak_kind()
            .history_key()
            .map(|kind| format!(".{kind}"))
            .unwrap_or_default();
        project_folder(&self.dir("peaks"), project)
            .join(format!("{}.{class}{kind}.json", safe(target)))
    }

    fn service_peaks_file(&self, project: &str, service: &str) -> PathBuf {
        service_peaks_path(&self.dir("peaks"), project, service)
    }

    /// What a service of `project` should get from earlier kills for memory, when any was recorded.
    pub fn service_memory(
        &self,
        project: &str,
        service: &str,
        machine_memory: u64,
    ) -> fastgate_diag::Result<Option<u64>> {
        service_limit(&self.service_peaks_file(project, service), machine_memory)
    }

    /// Records that `service` of `project` was killed for memory with `had` bytes, and returns what
    /// its next start gets: twice the largest kill recorded, at most a quarter of `machine_memory`.
    pub fn record_service_kill(
        &self,
        project: &str,
        service: &str,
        had: u64,
        machine_memory: u64,
    ) -> fastgate_diag::Result<u64> {
        let path = self.service_peaks_file(project, service);
        let mut best = had;
        update_peaks(&path, |peaks| {
            best = peaks.stopped_at.unwrap_or(0).max(had);
            // Low samples from before the kill no longer predict its next start.
            peaks.checks.clear();
            peaks.stopped_at = Some(best);
            peaks.was_stopped = true;
        })?;
        Ok(next_service_memory(best, machine_memory))
    }
}

/// The most memory a service can grow to automatically after kills: a quarter of `machine_memory`,
/// rounded down to whole MiB when at least 1 MiB so queue step sizes stay clean.
pub fn service_memory_cap(machine_memory: u64) -> u64 {
    let quarter = machine_memory / 4;
    let mib = 1u64 << 20;
    if quarter >= mib {
        quarter - quarter % mib
    } else {
        quarter
    }
}

fn next_service_memory(stopped_at: u64, machine_memory: u64) -> u64 {
    stopped_at
        .saturating_mul(2)
        .min(service_memory_cap(machine_memory))
}

fn service_peaks_path(peaks: &Path, project: &str, service: &str) -> PathBuf {
    project_folder(peaks, project).join(format!("service.{}.json", safe(service)))
}

/// What a service of `project` should get from earlier kills recorded under the queue folder `kept`.
pub fn service_memory_in(
    kept: &Path,
    project: &str,
    service: &str,
    machine_memory: u64,
) -> fastgate_diag::Result<Option<u64>> {
    let path = service_peaks_path(&crate::store::kept_folder(kept, "peaks"), project, service);
    service_limit(&path, machine_memory)
}

fn service_limit(path: &Path, machine_memory: u64) -> fastgate_diag::Result<Option<u64>> {
    Ok(read(path)?
        .and_then(|p| p.stopped_at)
        .map(|had| next_service_memory(had, machine_memory)))
}

fn push_sample(peaks: &mut Peaks, sample: Sample, keep: usize) {
    peaks.runs.push(sample);
    let excess = peaks.runs.len().saturating_sub(keep);
    peaks.runs.drain(..excess);
}

fn update_peaks(path: &Path, change: impl FnOnce(&mut Peaks)) -> fastgate_diag::Result<()> {
    update_if(path, |peaks| {
        change(peaks);
        true
    })
}

fn update_if(path: &Path, change: impl FnOnce(&mut Peaks) -> bool) -> fastgate_diag::Result<()> {
    make_dir(path.parent().unwrap_or(path))?;
    let _lock = lock(&path.with_extension("lock"))?;
    let mut peaks = read(path)?.unwrap_or_default();
    if !change(&mut peaks) {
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
fn lock(path: &Path) -> fastgate_diag::Result<fastgate_base::fs::flock::FileLock> {
    let file = crate::store::open_lock(path)?;
    fastgate_base::fs::flock::FileLock::exclusive(file).map_err(|e| io(path, "locked", &e))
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

fn round_mib(bytes: u64) -> u64 {
    let mib = 1u64 << 20;
    bytes.div_ceil(mib).saturating_mul(mib)
}

fn with_headroom(bytes: u64) -> u64 {
    bytes.saturating_add(bytes.div_ceil(4))
}

/// Where the queue folder of a home at `kept` keeps what the runs of `project` measured, whether or
/// not any did.
pub fn of_project(kept: &Path, project: &str) -> PathBuf {
    project_folder(&crate::store::kept_folder(kept, "peaks"), project)
}

fn project_folder(peaks: &Path, project: &str) -> PathBuf {
    peaks.join(safe(project))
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

    impl Store {
        /// Saves one measured pass through fastgate's own writer. It skips the opener, which
        /// reads the file first, so a damaged file reaches the writer.
        pub(crate) fn record_run(
            &self,
            project: &str,
            target: &str,
            class: Class,
            measured: Measured,
        ) -> fastgate_diag::Result<()> {
            WorkloadHistory {
                path: self.peaks_file(project, target, class),
                peaks: Peaks::default(),
            }
            .record_pass(MeasuredRun(Sample {
                measured,
                used: None,
                threads: None,
                width: None,
                rest: Map::new(),
            }))
        }

        /// The peaks of the runs that the history holds, oldest first.
        pub(crate) fn recorded_peaks(&self, project: &str, target: &str, class: Class) -> Vec<u64> {
            let history = self.workload_history(project, target, class);
            let runs = history.expect("reads").peaks.runs;
            runs.iter().map(|run| run.measured.peak).collect()
        }
    }

    fn m(peak: u64, wall_ms: u64) -> Measured {
        Measured {
            at_ms: 0,
            peak,
            cpu_usec: None,
            wall_ms,
        }
    }

    /// A Linux peak keeps the file it always had; a peak another platform counts differently
    /// gets a file of its own, so the two never mix in one forecast.
    #[test]
    fn a_peak_file_names_what_its_peaks_count_off_linux_only() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path()).unwrap();
        let file = store.peaks_file("p", "api", Class::Edit);
        let name = file.file_name().unwrap().to_str().unwrap();
        let expected = match fastgate_exec::isolation::host::peak_kind().history_key() {
            None => format!("{}.edit.json", safe("api")),
            Some(kind) => format!("{}.edit.{kind}.json", safe("api")),
        };
        assert_eq!(name, expected);
        assert_eq!(file.parent().unwrap(), store.dir("peaks").join(safe("p")));
    }

    #[test]
    fn an_invalid_sample_is_neither_skipped_nor_overwritten() {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(&dir.path().join("queue")).expect("store");
        let path = store.peaks_file("p", "t", Class::Edit);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("history dir");
        let text = br#"{"format":1,"runs":[{"at_ms":1,"peak":"bad","wall_ms":3}]}"#;
        std::fs::write(&path, text).expect("damaged sample");
        let opened = store.workload_history("p", "t", Class::Edit);
        let d = opened.err().expect("invalid v1 sample");
        assert_eq!(d.code.id, code::UNREADABLE_ENTRY.id);
        assert!(store.record_run("p", "t", Class::Edit, m(2, 3)).is_err());
        assert_eq!(std::fs::read(path).expect("history"), text);
    }

    #[test]
    fn the_usual_time_is_the_median_of_the_recent_runs() {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(dir.path()).expect("store");
        let usual = || {
            let history = store.workload_history("p", "t", Class::Suite);
            history.expect("reads").usual_ms()
        };
        assert_eq!(usual(), None);
        for (wall_ms, median) in [(10, 10), (30, 30), (20, 20)] {
            store
                .record_run("p", "t", Class::Suite, m(1, wall_ms))
                .expect("record");
            assert_eq!(usual(), Some(median), "after {wall_ms}");
        }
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
        let runs = |target, class| store.recorded_peaks("p", target, class).len();
        assert_eq!(runs("a/b c", Class::Suite), KEEP);
        assert_eq!(runs("other", Class::Suite), 0);
        assert_eq!(
            runs("a/b c", Class::Edit),
            0,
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
        assert_eq!(store.recorded_peaks("p", "t", Class::Edit), [7, 8]);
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

    #[test]
    fn a_killed_service_doubles_until_a_quarter_of_the_machine() {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(dir.path()).expect("store");
        let machine = 2u64 << 30;
        let mib = 1u64 << 20;
        assert_eq!(
            store.service_memory("p", "database.pg", machine).unwrap(),
            None
        );
        // Same kill reported twice is idempotent (e.g. multiple drops on one dead server).
        assert_eq!(
            store
                .record_service_kill("p", "database.pg", 128 * mib, machine)
                .unwrap(),
            256 * mib
        );
        assert_eq!(
            store
                .record_service_kill("p", "database.pg", 128 * mib, machine)
                .unwrap(),
            256 * mib
        );
        assert_eq!(
            store.service_memory("p", "database.pg", machine).unwrap(),
            Some(256 * mib)
        );
        // Second kill at 256 MiB doubles to 512 MiB (the quarter-machine cap of 2 GiB).
        assert_eq!(
            store
                .record_service_kill("p", "database.pg", 256 * mib, machine)
                .unwrap(),
            512 * mib
        );
        // Third kill at 512 MiB stays capped at 512 MiB.
        assert_eq!(
            store
                .record_service_kill("p", "database.pg", 512 * mib, machine)
                .unwrap(),
            512 * mib
        );
        assert_eq!(
            service_memory_in(dir.path(), "p", "database.pg", machine).unwrap(),
            Some(512 * mib)
        );
    }
}
