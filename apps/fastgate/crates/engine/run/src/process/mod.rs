//! Starting a target's children: under its `wrap` prefix, with its variables, from the project root,
//! in the target's cgroup slice, with every line of output in the target's log with secrets hidden.
//! A child that runs past its cap has its whole process tree killed, and a tree that outlives its
//! child is killed after a grace and reported, never taken as finished.

pub mod busy;
mod charges;
mod file_launch;
pub(crate) use file_launch::FileLog;
pub use file_launch::finish_case_group;
mod launch;
use launch::ChildArgs;
pub mod redact;
use charges::Charges;
// The scope module is the platform's: the supervisor's on Linux, and a stand-in with no slice
// elsewhere, so the session names it the same way on every platform.
use fastgate_exec::isolation::group::{retire, tree};
use fastgate_exec::isolation::systemd::retire as slice_retire;
pub(crate) use fastgate_exec::isolation::systemd::scope;
use fastgate_exec::isolation::{HoldEvidence, Unit, UnitCheck};
use fastgate_exec::process::{Retire, owned};
use fastgate_exec::process::{capture::ByteBudget, drain, writes::Usage};

use crate::folder::Folder;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_store::logs::TextLog;
use redact::Redactor;
use scope::Slice;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a target's processes may outlive the child that started them, holding its output or
/// running in its slice, before they are killed.
pub const GRACE: Duration = Duration::from_secs(10);

#[cfg(feature = "test-retirement")]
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
    /// Prefixes of variables whose names a shell cannot export, passed through `env` after the
    /// guard.
    unexported_env: Vec<&'static str>,
    isolated_environment: bool,
    log: Arc<Mutex<TextLog>>,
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
    hold_unit: Option<HoldEvidence>,
    unit_checks: Mutex<Vec<UnitCheck>>,
    /// A log write failed, so the log the output points at is not whole.
    log_failed: AtomicBool,
    /// The children that exited, not yet reaped.
    exited: Mutex<Vec<Child>>,
    charges: Mutex<Charges>,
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

/// How one bounded child ended, and its output.
pub struct Captured {
    pub end: Ended,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

enum RunOutput<'a> {
    Lines {
        stdout: &'a mut dyn FnMut(&str) -> bool,
        stderr: &'a mut dyn FnMut(&str),
    },
    Bounded(ByteBudget),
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
        share: &dyn crate::machine::Share,
    ) -> fastgate_diag::Result<Self> {
        let log = file_launch::new_log(folder, name, share)?;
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
        log: TextLog,
        slice: Option<Slice>,
    ) -> Self {
        Self::with_shared_log(
            root,
            wrap,
            env,
            log_path,
            Arc::new(Mutex::new(log)),
            slice,
            Redactor::from_process(env).with_arguments(wrap),
        )
    }

    fn with_shared_log(
        root: &Path,
        wrap: &[String],
        env: &BTreeMap<String, String>,
        log_path: PathBuf,
        log: Arc<Mutex<TextLog>>,
        slice: Option<Slice>,
        redactor: Redactor,
    ) -> Self {
        Self {
            root: root.to_owned(),
            wrap: wrap.to_vec(),
            env: env.clone(),
            unexported_env: Vec::new(),
            isolated_environment: false,
            log,
            log_path,
            file_markers: None,
            redactor,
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
        }
    }

    pub fn with_redactor(mut self, redactor: Redactor) -> Self {
        self.redactor = redactor;
        self
    }

    /// Variables whose names start with one of `prefixes` and that a shell cannot export reach
    /// the command through `env` after the guard.
    pub fn with_unexported_env(mut self, prefixes: Vec<&'static str>) -> Self {
        self.unexported_env = prefixes;
        self
    }

    pub(crate) fn with_isolated_environment(mut self, isolated: bool) -> Self {
        self.isolated_environment = isolated;
        self
    }

    pub fn with_work_check(mut self, check: Option<crate::machine::WorkCheck>) -> Self {
        self.work_check = check;
        self
    }

    /// Cases run under the lease's own unit when it is given.
    pub(crate) fn with_lease_slice(mut self, lease: Option<&Unit>) -> Self {
        self.lease_slice = lease.and_then(Unit::dir).map(Path::to_path_buf);
        self
    }

    /// Each producer's units hold their kill evidence through the lease's unit.
    pub fn with_unit_evidence(mut self, lease: Option<&Unit>) -> Self {
        self.hold_unit = lease.and_then(Unit::evidence);
        self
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
            RunOutput::Lines {
                stdout: &mut |line| on_line(line_text(line)),
                stderr: &mut |line| on_err(line_text(line)),
            },
        )
        .map(|run| run.end)
    }

    /// Gives both streams to the caller with their original line endings.
    pub fn run_capturing(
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
            RunOutput::Lines {
                stdout: &mut |line| {
                    out(line);
                    true
                },
                stderr: err,
            },
        )
        .map(|run| run.end)
    }

    /// Captures both streams without writing the raw producer output to the shared log.
    pub fn run_bounded(
        &self,
        argv: &[String],
        extra_env: &[(String, String)],
        cap: Duration,
        bytes: usize,
    ) -> fastgate_diag::Result<Captured> {
        self.run_producer(
            argv,
            extra_env,
            Some(cap),
            RunOutput::Bounded(ByteBudget::new(bytes)),
        )
    }

    fn run_producer(
        &self,
        argv: &[String],
        extra_env: &[(String, String)],
        cap: Option<Duration>,
        output: RunOutput<'_>,
    ) -> fastgate_diag::Result<Captured> {
        let Some(program) = argv.first() else {
            return Err(
                Diagnostic::error(&code::CANNOT_START, "the child has no executable").boxed(),
            );
        };
        let exec = self.wrap.first().unwrap_or(program);
        let limits = drain::Limits {
            cap,
            grace: self.grace,
        };
        limits
            .check()
            .map_err(|why| Diagnostic::error(&code::CANNOT_START, why).boxed())?;
        let started = Instant::now();
        let deadline = cap.and_then(|cap| started.checked_add(cap));
        self.note(&format!("$ {program}"));
        let (args, child) = self.start_producer(argv, extra_env, deadline)?;
        self.launched.store(true, Ordering::Relaxed);
        let pid = child.id();
        let mut kill = || {
            let workload_exec = scope::workload_observed(pid, &args.marker);
            self.kill_tree();
            workload_exec
        };
        let bounded = matches!(&output, RunOutput::Bounded(_));
        let drained = match output {
            RunOutput::Lines { stdout, stderr } => drain::wait(
                child,
                &limits,
                started,
                &mut |line| {
                    if stdout(line) {
                        self.note(line_text(line));
                    }
                },
                &mut |line| {
                    self.note(line_text(line));
                    stderr(line);
                },
                &mut kill,
            ),
            RunOutput::Bounded(bytes) => drain::capture(child, &limits, started, bytes, &mut kill),
        };
        owned::hold_if_stopping();
        let mut drained = match drained {
            Ok(drained) => drained,
            Err(failed) => {
                lock(&self.exited).push(failed.child);
                let _ = self.freeze();
                let _ = std::fs::remove_file(&args.marker);
                return Err(Diagnostic::error(&code::CANNOT_START, failed.why).boxed());
            }
        };
        if let Some(child) = drained.child.take() {
            lock(&self.exited).push(child);
        }
        if drained.abandoned || drained.unseen.is_some() {
            lock(&self.charges).retired(None, false);
        }
        let capture_fault = if bounded { drained.unread.take() } else { None };
        let ended = self.ended(&drained, started);
        self.started(&args.marker, exec)?;
        if let Some(why) = capture_fault {
            return Err(Diagnostic::error(&code::CANNOT_START, why).boxed());
        }
        if drained.termination == drain::Termination::StartupCap {
            return Err(Diagnostic::error(
                &code::CANNOT_START,
                "the time cap expired before workload exec could be confirmed",
            )
            .boxed());
        }
        let [stdout, stderr] = drained.take_captured();
        Ok(Captured {
            end: ended,
            stdout,
            stderr,
        })
    }

    fn start_producer(
        &self,
        argv: &[String],
        extra_env: &[(String, String)],
        deadline: Option<Instant>,
    ) -> fastgate_diag::Result<(ChildArgs, Child)> {
        let env = self.child_env(extra_env);
        let args = self.command_line(argv, env)?;
        match self.spawn(&args, deadline) {
            Ok(child) => Ok((args, child)),
            Err(error) => {
                lock(&self.charges).retired(None, false);
                Err(error)
            }
        }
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
                slice_retire::slice(slice, self.grace)
            } else {
                lock(&self.charges)
                    .if_exclusive(|| {
                        slice_retire::slice_reaping(slice, self.grace, || {
                            tree::no_children().map(|_| ())
                        })
                    })
                    .unwrap_or_else(|| slice_retire::slice(slice, self.grace))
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
        if Arc::strong_count(&self.log) == 1
            && let Err(error) = lock(&self.log).publish()
        {
            self.fault(Diagnostic::error(
                &code::CANNOT_START,
                format!("could not publish {}: {error}", self.log_path.display()),
            ));
        }
        let faults = std::mem::take(&mut *lock(&self.faults));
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
        let error = |why: String| Diagnostic::error(&code::CANNOT_START, self.redact(&why)).boxed();
        match read {
            Ok(bytes) if bytes == b"ready" => removed.map_err(|why| {
                error(format!(
                    "could not remove startup marker {}: {why}",
                    marker.display()
                ))
            }),
            Ok(_) => Err(self.not_executed(program)),
            Err(why) if self.scoped() => Err(fastgate_exec::process::guard::unavailable(&format!(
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
        Diagnostic::error(&code::CANNOT_START, self.redact(&why)).boxed()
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
            TextLog::new(
                std::fs::File::options()
                    .write(true)
                    .open("/dev/full")
                    .expect("the device opens"),
            ),
            None,
        );
        launcher.note("one");
        launcher.note("two");
        let faults = launcher.finish().faults;
        assert_eq!(faults.len(), 1, "{faults:?}");
        assert_eq!(faults[0].exit_code(), 3);
    }
}
