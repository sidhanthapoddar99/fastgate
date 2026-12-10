//! What recent runs of a target measured: their peak memory, CPU time and wall time. The queue
//! estimates a run's memory from its target's recent peaks, and how long a lease will last from
//! its recent wall times. A file per project, target and class keeps the last runs, newest last:
//! a one-test edit run of a target needs far less than its suite.
//!
//! Every update holds the file's own lock from the read to the rename, so two runs that finish at
//! once both keep their sample, and the largest peak is never lost. A run's fields that a later
//! version adds survive a rewrite by this one. A file that cannot be read, or is in another format,
//! is an error and stays as it is: only a missing one starts a history afresh.

use crate::launch::{Ended, Finished, TempUsage};
#[cfg(not(target_os = "linux"))]
use crate::store::MAX_BYTES;
use crate::store::{Store, io, make_dir, read_small};
#[cfg(target_os = "linux")]
use fastgate_base::bounded_io::MAX_BYTES;
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_schedule::Request;
use fastgate_schedule::model::{Class, FORMAT, TempLimits};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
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
    /// The largest complete measurements of the two temporary roots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    temp_peak: Option<TempLimits>,
    /// Each run as it was written, so a field this version does not know is kept.
    runs: Vec<Sample>,
    #[serde(flatten)]
    rest: Map<String, Value>,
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

/// Observations for one exact workload.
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
        let temp = self.peaks.temp_peak();
        if let Some(peak) = temp {
            // The independent file sample can see a burst between cgroup polls.
            let memory_floor = with_headroom(peak.tmpdir.max(peak.scratch));
            projection.memory = projection.memory.max(round_mib(memory_floor));
        }
        Some(projection)
    }

    pub fn record_pass(&self, measured: MeasuredRun) -> fastgate_diag::Result<()> {
        update_peaks(&self.path, |peaks| {
            push_sample(peaks, measured.0);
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
}

impl Estimate {
    /// Apply headroom without exceeding the declared cap or dropping below the small-job floor.
    pub fn bounded_memory(self, declared: u64) -> u64 {
        self.memory.max(256 << 20).min(declared)
    }

    /// Supply admission and duration forecasts without changing the declared limits.
    pub fn apply(self, request: &mut Request, minimum_memory: u64) {
        let declared = request.ask.memory;
        request.memory_estimate = Some(
            self.bounded_memory(declared)
                .max(minimum_memory.min(declared)),
        );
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
        };
        let kind = fastgate_exec::isolation::host::peak_kind()
            .history_key()
            .map(|kind| format!(".{kind}"))
            .unwrap_or_default();
        self.dir("peaks")
            .join(safe(project))
            .join(format!("{}.{class}{kind}.json", safe(target)))
    }
}

fn push_sample(peaks: &mut Peaks, sample: Sample) {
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
#[cfg(target_os = "linux")]
fn lock(path: &Path) -> fastgate_diag::Result<fastgate_base::fs::flock::FileLock> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(path)
        .map_err(|e| io(path, "opened", &e))?;
    fastgate_base::fs::flock::FileLock::exclusive(file).map_err(|e| io(path, "locked", &e))
}

#[cfg(not(target_os = "linux"))]
fn lock(path: &Path) -> fastgate_diag::Result<fastgate_base::fs::flock::FileLock> {
    let file = crate::store::open_lock(path)?;
    fastgate_base::fs::flock::FileLock::exclusive(file).map_err(|error| io(path, "locked", &error))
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

    /// A Linux peak keeps the file it always had; a peak another platform counts differently
    /// gets a file of its own, so the two never mix in one forecast.
    #[test]
    fn a_peak_file_names_what_its_peaks_count_off_linux_only() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path()).unwrap();
        let file = store.peaks_file("p", "api", Class::Edit);
        let name = file.file_name().unwrap().to_str().unwrap();
        #[cfg(target_os = "linux")]
        assert_eq!(name, format!("{}.edit.json", safe("api")));
        #[cfg(windows)]
        assert_eq!(name, format!("{}.edit.commit.json", safe("api")));
        #[cfg(target_os = "macos")]
        assert_eq!(name, format!("{}.edit.resident.json", safe("api")));
        assert_eq!(file.parent().unwrap(), store.dir("peaks").join(safe("p")));
    }

    #[test]
    fn unmeasured_temporary_peaks_still_preserve_the_memory_forecast() {
        #[cfg(unix)]
        use std::os::unix::process::ExitStatusExt;
        #[cfg(windows)]
        use std::os::windows::process::ExitStatusExt;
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
            write_cap: None,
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
    }

    #[test]
    fn a_complete_temporary_peak_stays_in_the_admission_forecast() {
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
            history().record_pass(MeasuredRun(sample(warm))).unwrap();
        }
        let estimate = history().estimate().unwrap();
        assert_eq!(estimate.bounded_memory(1 << 30), 480 << 20);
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
