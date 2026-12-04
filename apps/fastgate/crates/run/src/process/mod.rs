//! Starting a target's children: under its `wrap` prefix, with its variables, from the project root,
//! in the target's cgroup slice, with every line of output in the target's log with secrets hidden.
//! A child that runs past its cap has its whole process tree killed, and a tree that outlives its
//! child is killed after a grace and reported, never taken as finished.

mod artifacts;
pub mod busy;
pub(crate) use artifacts::executable_stamps;
mod charges;
mod file_launch;
pub(crate) use file_launch::{FileLog, finish_case_group};
mod launch;
pub(crate) use launch::WriteProfile;
mod recording;
pub mod redact;
pub mod stable_temp;
use charges::Charges;
pub use fastgate_process::process::{Retire, guard, owned, scope, tree};
use fastgate_process::process::{drain, retire, writes::Usage};

use crate::folder::Folder;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_observe::Recorder;
use recording::Delegation;
use redact::Redactor;
use scope::Slice;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a target's processes may outlive the child that started them, holding its output or
/// running in its slice, before they are killed.
pub const GRACE: Duration = Duration::from_secs(10);

#[cfg(any(test, feature = "test-retirement"))]
const FIXTURE_GRACE: Duration = Duration::from_millis(500);

fn launcher_grace() -> Duration {
    #[cfg(feature = "test-retirement")]
    if std::env::var_os("FG_TEST_RUNTIME").is_some()
        && std::env::var_os("FG_TEST_SHORT_RETIREMENT").is_some_and(|value| value == "1")
    {
        return FIXTURE_GRACE;
    }
    GRACE
}

/// Starts one target's children.
pub struct Launcher {
    root: PathBuf,
    wrap: Vec<String>,
    env: BTreeMap<String, String>,
    log: Arc<Mutex<File>>,
    log_path: PathBuf,
    file_markers: Option<PathBuf>,
    redactor: Redactor,
    slice: Mutex<Option<Arc<Slice>>>,
    /// How long a tree may outlive its child.
    grace: Duration,
    /// A tree outlived its child and was killed.
    forced: AtomicBool,
    /// How many children this launcher has started, which names each one's guard marker.
    starts: AtomicU32,
    launched: AtomicBool,
    /// What went wrong while the target's children ran that their ends do not show, such as a
    /// child not seen inside its guard or a log line that could not be written.
    faults: Mutex<Vec<Diagnostic>>,
    work_check: Option<crate::machine::WorkCheck>,
    lease_slice: Option<PathBuf>,
    hold_unit: Option<crate::machine::HoldUnit>,
    unit_checks: Mutex<Vec<crate::machine::UnitCheck>>,
    /// A log write failed, so the log the output points at is not whole.
    log_failed: AtomicBool,
    /// The children that exited, not yet reaped.
    exited: Mutex<Vec<Child>>,
    charges: Mutex<Charges>,
    recorder: Mutex<Option<Recorder>>,
    narrow: bool,
    stable_temp: Option<stable_temp::StableTemp>,
    avoid_stable_temp: AtomicBool,
    rust_case_recording: bool,
    rust_case_mode: crate::contract::RustCaseMode,
    rust_recorder_budget: Option<fastgate_queue::history::RecorderBudget>,
    retain_rust_case_proof: bool,
    artifacts: artifacts::Capture,
    isolated: bool,
    explicit: bool,
    writes: Option<launch::WriteBoundary>,
}

/// The value behind `m`, even when a thread that held it panicked.
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// What a launcher saw once the target's last child ended.
#[derive(Debug)]
pub struct Finished {
    /// The slice's peak memory, when a cgroup measured it.
    pub peak_bytes: Option<u64>,
    pub retire: Retire,
    /// Every fault the launcher met, in order.
    pub faults: Vec<Diagnostic>,
}

/// How one child ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ended {
    /// The exit status; `None` when a signal ended it.
    pub exit: Option<i32>,
    pub signal: Option<nix::sys::signal::Signal>,
    /// fastgate killed the tree at its cap.
    pub killed: bool,
    pub wall: Duration,
}

impl Launcher {
    /// A launcher whose children log to `log_path` and, when `slice` is given, run in it.
    pub fn new(
        root: &Path,
        wrap: &[String],
        env: &BTreeMap<String, String>,
        folder: &Folder,
        name: &str,
        slice: Option<Slice>,
    ) -> fastgate_diag::Result<Self> {
        let log = folder
            .new_file(name)
            .map_err(|why| Diagnostic::error(&code::CANNOT_START, why))?;
        Ok(Self::with_log(
            root,
            wrap,
            env,
            folder.path().join(name),
            log,
            slice,
        ))
    }

    fn with_log(
        root: &Path,
        wrap: &[String],
        env: &BTreeMap<String, String>,
        log_path: PathBuf,
        log: File,
        slice: Option<Slice>,
    ) -> Self {
        Self::with_shared_log(root, wrap, env, log_path, Arc::new(Mutex::new(log)), slice)
    }

    fn with_shared_log(
        root: &Path,
        wrap: &[String],
        env: &BTreeMap<String, String>,
        log_path: PathBuf,
        log: Arc<Mutex<File>>,
        slice: Option<Slice>,
    ) -> Self {
        let mut environment = env.clone();
        // The gate's plan belongs to this runner. Tools and nested runs only see its limits.
        let width_plan = crate::nextest::capacity::ENV;
        if env.contains_key(width_plan) || std::env::var_os(width_plan).is_some() {
            environment.insert(width_plan.into(), String::new());
        }
        let case_plan = "FG_RUST_CASE_RECORDING";
        let rust_case_recording = std::env::var_os(case_plan).is_some_and(|value| value == "1")
            && std::env::var_os("CTL_MERGE").is_none_or(|value| value != "1");
        if env.contains_key(case_plan) || std::env::var_os(case_plan).is_some() {
            environment.insert(case_plan.into(), String::new());
        }
        let fence_copies = fastgate_process::process::scope::CTL_FENCE_COPIES_ENV;
        if env.contains_key(fence_copies) || std::env::var_os(fence_copies).is_some() {
            environment.insert(fence_copies.into(), String::new());
        }
        #[cfg(feature = "test-scratch")]
        if std::env::var_os("FG_TEST_RUST_CASE_RECEIPT").is_some() {
            environment.insert("FG_TEST_RUST_CASE_RECEIPT".into(), String::new());
        }
        Self {
            root: root.to_owned(),
            wrap: wrap.to_vec(),
            env: environment,
            log,
            log_path,
            file_markers: None,
            redactor: Redactor::from_process(env).with_arguments(wrap),
            slice: Mutex::new(slice.map(Arc::new)),
            grace: launcher_grace(),
            forced: AtomicBool::new(false),
            starts: AtomicU32::new(0),
            launched: AtomicBool::new(false),
            faults: Mutex::new(Vec::new()),
            work_check: None,
            lease_slice: None,
            hold_unit: None,
            unit_checks: Mutex::new(Vec::new()),
            log_failed: AtomicBool::new(false),
            exited: Mutex::new(Vec::new()),
            charges: Mutex::new(Charges::new()),
            recorder: Mutex::new(None),
            narrow: false,
            stable_temp: None,
            avoid_stable_temp: AtomicBool::new(false),
            rust_case_recording,
            rust_case_mode: crate::contract::RustCaseMode::default(),
            rust_recorder_budget: None,
            retain_rust_case_proof: false,
            artifacts: artifacts::Capture::default(),
            isolated: false,
            explicit: false,
            writes: None,
        }
    }

    pub(crate) fn records_rust_cases(&self) -> bool {
        self.rust_case_recording
            && self.wrap.is_empty()
            && lock(&self.recorder).is_none()
            && !self.has_sealed_writes()
    }

    pub(crate) fn with_rust_case_recording(
        mut self,
        enabled: bool,
        mode: crate::contract::RustCaseMode,
    ) -> Self {
        if enabled {
            self.rust_case_mode = mode;
        }
        self.rust_case_recording |= enabled;
        self.retain_rust_case_proof = enabled;
        self
    }

    pub(crate) fn rust_case_mode(&self) -> crate::contract::RustCaseMode {
        self.rust_case_mode
    }

    pub(crate) fn retains_rust_case_proof(&self) -> bool {
        self.retain_rust_case_proof
    }

    #[cfg(test)]
    pub(crate) fn with_short_fixture_grace(mut self) -> Self {
        self.grace = FIXTURE_GRACE;
        self
    }

    pub fn with_redactor(mut self, redactor: Redactor) -> Self {
        self.redactor = redactor;
        self
    }

    pub fn with_work_check(mut self, check: Option<crate::machine::WorkCheck>) -> Self {
        self.work_check = check;
        self
    }

    pub(crate) fn with_lease_slice(mut self, slice: Option<&Path>) -> Self {
        self.lease_slice = slice.map(Path::to_path_buf);
        self
    }

    pub fn with_unit_evidence(mut self, hold: Option<crate::machine::HoldUnit>) -> Self {
        self.hold_unit = hold;
        self
    }

    pub(crate) fn seed_environment(&self) -> Option<&BTreeMap<String, String>> {
        (!self.isolated && !self.explicit && self.writes.is_none()).then_some(&self.env)
    }

    pub fn log_path(&self) -> &Path {
        &self.log_path
    }

    /// Writes one line to the log, with secrets hidden. A line that cannot be written is a fault
    /// of the target, once, because the output points at a log that would not hold it.
    pub fn note(&self, line: &str) {
        let written = match self.log.lock() {
            Ok(mut f) => writeln!(f, "{}", self.redactor.apply(line)).map_err(|e| e.to_string()),
            Err(_) => Err("the log's lock was poisoned".to_owned()),
        };
        if let Err(why) = written
            && !self.log_failed.swap(true, Ordering::SeqCst)
        {
            self.fault(Diagnostic::error(
                &code::CANNOT_START,
                format!(
                    "the log {} could not be written, so it is not whole: {why}",
                    self.log_path.display()
                ),
            ));
        }
    }

    /// Records a fault the target's verdict must weigh.
    pub fn fault(&self, d: Diagnostic) {
        match self.faults.lock() {
            Ok(mut f) => f.push(d),
            Err(poisoned) => poisoned.into_inner().push(d),
        }
    }

    /// Hides secrets in `text`.
    pub fn redact(&self, text: &str) -> String {
        self.redactor.apply(text)
    }

    /// Runs `argv` under the target's guard and waits for it. Each stdout line goes to `on_line`
    /// and, unless it returns `false`, to the log; stderr goes to the log. Past `cap`, the whole
    /// tree is killed.
    pub fn run(
        &self,
        argv: &[String],
        extra_env: &[(String, String)],
        cap: Option<Duration>,
        on_line: &mut dyn FnMut(&str) -> bool,
    ) -> fastgate_diag::Result<Ended> {
        self.run_observed(argv, extra_env, cap, on_line, &mut |_| {})
    }

    pub fn run_observed(
        &self,
        argv: &[String],
        extra_env: &[(String, String)],
        cap: Option<Duration>,
        on_line: &mut dyn FnMut(&str) -> bool,
        on_err: &mut dyn FnMut(&str),
    ) -> fastgate_diag::Result<Ended> {
        self.run_producer(
            argv,
            extra_env,
            cap,
            &mut |line| on_line(line_text(line)),
            &mut |line| on_err(line_text(line)),
            Delegation::None,
        )
    }

    /// Gives both streams to the caller with their original line endings.
    pub(crate) fn run_capturing(
        &self,
        argv: &[String],
        cap: Option<Duration>,
        out: &mut dyn FnMut(&str),
        err: &mut dyn FnMut(&str),
    ) -> fastgate_diag::Result<Ended> {
        self.run_producer(
            argv,
            &[],
            cap,
            &mut |line| {
                out(line);
                true
            },
            err,
            Delegation::None,
        )
    }

    pub(crate) fn run_delegated(
        &self,
        argv: &[String],
        extra_env: &[(String, String)],
        cap: Duration,
        recording: bool,
        on_line: &mut dyn FnMut(&str) -> bool,
    ) -> fastgate_diag::Result<Ended> {
        self.run_producer(
            argv,
            extra_env,
            Some(cap),
            &mut |line| on_line(line_text(line)),
            &mut |_| {},
            if recording {
                Delegation::Recorder
            } else {
                Delegation::Cases
            },
        )
    }

    fn run_producer(
        &self,
        argv: &[String],
        extra_env: &[(String, String)],
        cap: Option<Duration>,
        on_line: &mut dyn FnMut(&str) -> bool,
        on_err: &mut dyn FnMut(&str),
        delegation: Delegation,
    ) -> fastgate_diag::Result<Ended> {
        let Some(program) = argv.first() else {
            return Err(Box::new(Diagnostic::error(
                &code::CANNOT_START,
                "the child has no executable",
            )));
        };
        let exec = self.wrap.first().unwrap_or(program);
        let limits = drain::Limits {
            cap,
            grace: self.grace,
        };
        limits
            .check()
            .map_err(|why| Box::new(Diagnostic::error(&code::CANNOT_START, why)))?;
        let started = Instant::now();
        let deadline = cap.and_then(|cap| started.checked_add(cap));
        self.note(&format!("$ {program}"));
        let (args, child) = self.start_producer(argv, extra_env, deadline, delegation)?;
        self.launched.store(true, Ordering::Relaxed);
        let pid = child.id();
        let drained = drain::wait(
            child,
            &limits,
            started,
            &mut |line| {
                if on_line(line) {
                    self.note(line_text(line));
                }
            },
            &mut |line| {
                self.note(line_text(line));
                on_err(line);
            },
            &mut || {
                let workload_exec = scope::workload_observed(pid, &args.marker);
                self.kill_tree();
                workload_exec
            },
        );
        owned::hold_if_stopping();
        let mut drained = match drained {
            Ok(drained) => drained,
            Err(failed) => {
                lock(&self.exited).push(failed.child);
                let retire = self.freeze();
                let interrupted = Ended {
                    exit: None,
                    signal: None,
                    killed: true,
                    wall: started.elapsed(),
                };
                self.stop_trace(
                    args.capture,
                    (retire == Ok(Retire::Clean)).then_some(&interrupted),
                );
                let _ = std::fs::remove_file(&args.marker);
                return Err(Box::new(Diagnostic::error(&code::CANNOT_START, failed.why)));
            }
        };
        if let Some(child) = drained.child.take() {
            lock(&self.exited).push(child);
        }
        if drained.abandoned || drained.unseen.is_some() {
            lock(&self.charges).retired(None, false);
        }
        let ended = self.ended(&drained, started);
        let natural = drained.termination == drain::Termination::Natural;
        let never_executed = self.finish_producer_trace(args, exec, &ended, natural)?;
        if never_executed {
            // The guard execs the tracer, which then looks the program up itself.
            return Err(self.not_executed(exec));
        }
        if drained.termination == drain::Termination::StartupCap {
            return Err(Box::new(Diagnostic::error(
                &code::CANNOT_START,
                "the time cap expired before workload exec could be confirmed",
            )));
        }
        Ok(ended)
    }

    fn start_producer(
        &self,
        argv: &[String],
        extra_env: &[(String, String)],
        deadline: Option<Instant>,
        delegation: Delegation,
    ) -> fastgate_diag::Result<(recording::ChildArgs, Child)> {
        loop {
            let env = self.child_env(extra_env);
            let mut args = self.command_line(argv, env, deadline, delegation)?;
            match self.spawn(&mut args, deadline, delegation) {
                Ok(Some(child)) => return Ok((args, child)),
                // The held command did not reach its payload. The next attempt uses lease TMPDIR.
                Ok(None) => continue,
                Err(error) => {
                    lock(&self.charges).retired(None, false);
                    self.stop_trace(args.capture, None);
                    return Err(error);
                }
            }
        }
    }

    fn finish_producer_trace(
        &self,
        args: recording::ChildArgs,
        exec: &str,
        ended: &Ended,
        natural: bool,
    ) -> fastgate_diag::Result<bool> {
        if args.capture.narrow {
            let verified = self.started(&args.marker, exec);
            let never_executed =
                self.stop_trace(args.capture, (natural && verified.is_ok()).then_some(ended));
            verified?;
            return Ok(never_executed);
        }
        let never_executed = self.stop_trace(args.capture, Some(ended));
        self.started(&args.marker, exec)?;
        Ok(never_executed)
    }

    /// How a drained child ended, noted in the log. Leftovers that held its output mark the tree
    /// as forced, so it is never taken as retired by itself.
    fn ended(&self, drained: &drain::Drained, started: Instant) -> Ended {
        if drained.termination == drain::Termination::PipeGrace || drained.abandoned {
            self.forced.store(true, Ordering::Relaxed);
            self.note(
                "processes the child left behind held its output past the grace, and were killed",
            );
        }
        for why in [&drained.unseen, &drained.unread].into_iter().flatten() {
            self.fault(Diagnostic::error(&code::INTERRUPTED, why.clone()));
        }
        let ended = Ended {
            exit: drained.exit,
            signal: drained.signal,
            killed: drained.termination == drain::Termination::WorkloadCap,
            wall: drained.wall.unwrap_or_else(|| started.elapsed()),
        };
        self.note(&format!(
            "exit {:?} after {:.1}s",
            ended.exit,
            ended.wall.as_secs_f64()
        ));
        ended
    }

    /// Finishes a producer before anything can read its outputs or start a new producer.
    pub fn freeze(&self) -> fastgate_diag::Result<Retire> {
        let retire = self.retire_children();
        if retire == Retire::Clean {
            return Ok(retire);
        }
        self.forced.store(true, Ordering::Relaxed);
        let fault = Diagnostic::error(
            &code::INTERRUPTED,
            format!("a producer's tree did not retire cleanly ({retire:?})"),
        );
        if retire == Retire::Unknown {
            Err(Box::new(fault))
        } else {
            self.fault(fault);
            Ok(retire)
        }
    }

    fn retire_children(&self) -> Retire {
        if !self.launched.load(Ordering::Relaxed) {
            return Retire::Clean;
        }
        let reaped = std::cell::Cell::new(true);
        let reap = || {
            for child in std::mem::take(&mut *lock(&self.exited)) {
                if let Err(why) = owned::reap(child) {
                    reaped.set(false);
                    self.fault(Diagnostic::error(&code::INTERRUPTED, why));
                }
            }
        };
        let retired = self.retire_tree(reap);
        {
            let slice = lock(&self.slice);
            lock(&self.charges).retired(
                slice.as_deref().and_then(Slice::locate),
                reaped.get() && retired != Retire::Unknown,
            );
        }
        for check in std::mem::take(&mut *lock(&self.unit_checks)) {
            if let Err(why) = check() {
                self.fault(Diagnostic::error(&code::INTERRUPTED, why));
            }
        }
        if retired == Retire::Unknown {
            owned::block_launches();
        } else {
            self.retire_output_query();
        }
        retired
    }

    fn retire_tree(&self, reap: impl FnOnce()) -> Retire {
        let began = Instant::now();
        let slice = lock(&self.slice);
        let separate_case = self.file_markers.is_some() && slice.is_some();
        let (mut retired, fault) = if let Some(slice) = slice.as_ref() {
            reap();
            if separate_case {
                retire::slice(slice, self.grace)
            } else {
                lock(&self.charges)
                    .if_exclusive(|| {
                        retire::slice_reaping(slice, self.grace, || tree::no_children().map(|_| ()))
                    })
                    .unwrap_or_else(|| retire::slice(slice, self.grace))
            }
        } else {
            let mut reap = Some(reap);
            let retirement = lock(&self.charges)
                .if_exclusive(|| retire::tree(self.grace, reap.take().expect("reap once")));
            if let Some(reap) = reap {
                reap();
            }
            retirement.unwrap_or((Retire::Unknown, None))
        };
        if let Some(why) = fault {
            self.fault(Diagnostic::error(&code::INTERRUPTED, why));
        }
        // A wrapper may leave a child outside its scope. The subreaper owns it even then.
        if separate_case {
            // A sibling can still own children. The coordinator proves global retirement
            // after joining every case, before it returns any records.
            return retired;
        }
        if slice.is_some() && retired != Retire::Unknown {
            retired = lock(&self.charges)
                .if_exclusive(|| {
                    self.retire_adopted(retired, self.grace.saturating_sub(began.elapsed()))
                })
                .unwrap_or(retired);
        }
        confirm_reaped(retired, owned::children().is_empty())
    }

    fn retire_adopted(&self, retired: Retire, remaining_grace: Duration) -> Retire {
        if tree::no_children() == Ok(true) {
            return retired;
        }
        // A scoped launcher can leave a helper briefly outside its scope. Give it the
        // remaining retirement grace before treating it as a live leftover.
        let (remaining, fault) = retire::tree(remaining_grace, || {});
        if let Some(why) = fault {
            self.fault(Diagnostic::error(&code::INTERRUPTED, why));
        }
        if remaining == Retire::Clean {
            retired
        } else {
            remaining
        }
    }

    /// The target's latest complete write observation, after its producers have retired.
    pub fn writes(&self) -> Result<Usage, &'static str> {
        lock(&self.charges).usage()
    }

    /// The slice's peak memory, retirement and faults, after the last producer.
    pub fn finish(&self) -> Finished {
        let peak_bytes = lock(&self.slice).as_deref().and_then(Slice::peak_bytes);
        let retire = match self.retire_children() {
            Retire::Clean if self.forced.load(Ordering::Relaxed) => Retire::Killed,
            r => r,
        };
        self.verify_reader_mounts();
        let faults = std::mem::take(&mut *lock(&self.faults));
        if self.narrow && (retire != Retire::Clean || !faults.is_empty()) {
            self.refuse_observation(fastgate_observe::Unkeyable::IncompleteTrace);
        }
        if let Some(temp) = &self.stable_temp
            && !self.avoid_stable_temp.load(Ordering::Relaxed)
            && let Err(why) = temp.check_identity()
        {
            self.refuse_stable_temp(&why);
        }
        Finished {
            peak_bytes,
            retire,
            faults,
        }
    }

    /// The startup shell leaves its marker only after its guard or acknowledgement check.
    /// If final exec returns, the shell clears the marker before exiting.
    fn started(&self, marker: &Path, program: &str) -> fastgate_diag::Result<()> {
        let read = std::fs::read(marker);
        let removed = std::fs::remove_file(marker);
        let error =
            |why: String| Box::new(Diagnostic::error(&code::CANNOT_START, self.redact(&why)));
        match read {
            Ok(bytes) if bytes == b"ready" => removed.map_err(|why| {
                error(format!(
                    "could not remove startup marker {}: {why}",
                    marker.display()
                ))
            }),
            Ok(_) => Err(self.not_executed(program)),
            Err(why) if self.scoped() => Err(crate::guard::unavailable(&format!(
                "the child did not reach the start of its command inside the slice with swap off ({why}); see {}",
                self.log_path.display()
            ))),
            Err(why) => Err(error(format!(
                "`{program}` could not be started ({why}); see {}",
                self.log_path.display()
            ))),
        }
    }

    fn not_executed(&self, program: &str) -> Box<Diagnostic> {
        let why = format!(
            "`{program}` could not be executed; see {}",
            self.log_path.display()
        );
        Box::new(Diagnostic::error(&code::CANNOT_START, self.redact(&why)))
    }

    /// Whether the children run in a measured cgroup slice.
    pub fn scoped(&self) -> bool {
        lock(&self.slice).is_some()
    }
}

fn line_text(line: &str) -> &str {
    line.trim_end_matches(['\n', '\r'])
}

fn confirm_reaped(retired: Retire, all_reaped: bool) -> Retire {
    if all_reaped { retired } else { Retire::Unknown }
}

#[cfg(test)]
mod log_tests {
    use super::*;

    #[test]
    fn the_production_retirement_grace_is_ten_seconds() {
        assert_eq!(launcher_grace(), Duration::from_secs(10));
    }

    #[test]
    fn a_log_that_cannot_be_written_is_a_fault_named_once() {
        let launcher = Launcher::with_log(
            Path::new("/"),
            &[],
            &BTreeMap::new(),
            PathBuf::from("/dev/full"),
            File::options()
                .write(true)
                .open("/dev/full")
                .expect("the device opens"),
            None,
        );
        launcher.note("one");
        launcher.note("two");
        let faults = launcher.finish().faults;
        assert_eq!(faults.len(), 1, "{faults:?}");
        assert_eq!(faults[0].exit_code(), 3);
    }
}
