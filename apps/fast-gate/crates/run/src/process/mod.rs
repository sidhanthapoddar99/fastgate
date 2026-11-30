//! Starting a target's children: under its `wrap` prefix, with its variables, from the project root,
//! in the target's cgroup slice, with every line of output in the target's log with secrets hidden.
//! A child that runs past its cap has its whole process tree killed, and a tree that outlives its
//! child is killed after a grace and reported, never taken as finished.

mod charges;
pub mod redact;
use charges::Charges;
pub use fast_gate_process::process::{Retire, guard, owned, scope, tree};
use fast_gate_process::process::{drain, retire, writes::Usage};

use crate::folder::Folder;
use fast_gate_diag::{Diagnostic, codes::run as code};
use redact::Redactor;
use scope::{SLICE_ENV, Slice};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a target's processes may outlive the child that started them, holding its output or
/// running in its slice, before they are killed.
pub const GRACE: Duration = Duration::from_secs(10);

/// Starts one target's children.
pub struct Launcher {
    root: PathBuf,
    wrap: Vec<String>,
    env: BTreeMap<String, String>,
    log: Arc<Mutex<File>>,
    log_path: PathBuf,
    redactor: Redactor,
    slice: Mutex<Option<Slice>>,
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
    hold_unit: Option<crate::machine::HoldUnit>,
    unit_checks: Mutex<Vec<crate::machine::UnitCheck>>,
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
    /// fast-gate killed the tree at its cap.
    pub killed: bool,
    pub wall: Duration,
}

type ChildArgs = (Vec<String>, PathBuf, Vec<(String, String)>);

impl Launcher {
    /// A launcher whose children log to `log_path` and, when `slice` is given, run in it.
    pub fn new(
        root: &Path,
        wrap: &[String],
        env: &BTreeMap<String, String>,
        folder: &Folder,
        name: &str,
        slice: Option<Slice>,
    ) -> fast_gate_diag::Result<Self> {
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
        Self {
            root: root.to_owned(),
            wrap: wrap.to_vec(),
            env: env.clone(),
            log: Arc::new(Mutex::new(log)),
            log_path,
            redactor: Redactor::from_process(env).with_arguments(wrap),
            slice: Mutex::new(slice),
            grace: GRACE,
            forced: AtomicBool::new(false),
            starts: AtomicU32::new(0),
            launched: AtomicBool::new(false),
            faults: Mutex::new(Vec::new()),
            work_check: None,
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

    pub fn with_work_check(mut self, check: Option<crate::machine::WorkCheck>) -> Self {
        self.work_check = check;
        self
    }

    pub fn with_unit_evidence(mut self, hold: Option<crate::machine::HoldUnit>) -> Self {
        self.hold_unit = hold;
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
    ) -> fast_gate_diag::Result<Ended> {
        self.run_observed(argv, extra_env, cap, on_line, &mut |_| {})
    }

    pub fn run_observed(
        &self,
        argv: &[String],
        extra_env: &[(String, String)],
        cap: Option<Duration>,
        on_line: &mut dyn FnMut(&str) -> bool,
        on_err: &mut dyn FnMut(&str),
    ) -> fast_gate_diag::Result<Ended> {
        let Some(program) = argv.first() else {
            return Err(Box::new(Diagnostic::error(
                &code::CANNOT_START,
                "the child has no executable",
            )));
        };
        let exec = self.wrap.first().unwrap_or(program);
        let (full, marker, env) = self.command_line(argv, self.child_env(extra_env))?;
        self.note(&format!("$ {program}"));
        let limits = drain::Limits {
            cap,
            grace: self.grace,
        };
        limits
            .check()
            .map_err(|why| Box::new(Diagnostic::error(&code::CANNOT_START, why)))?;
        let started = Instant::now();
        let deadline = cap.and_then(|cap| started.checked_add(cap));
        let child = self.spawn(&full, &env, deadline).inspect_err(|_| {
            lock(&self.charges).retired(None, false);
        })?;
        self.launched.store(true, Ordering::Relaxed);
        let pid = child.id();
        let drained = drain::wait(
            child,
            &limits,
            started,
            &mut |line| {
                if on_line(line) {
                    self.note(line);
                }
            },
            &mut |line| {
                self.note(line);
                on_err(line);
            },
            &mut || {
                let workload_exec = scope::workload_observed(pid, &marker);
                self.kill_tree(pid);
                workload_exec
            },
        );
        owned::hold_if_stopping();
        let mut drained = match drained {
            Ok(drained) => drained,
            Err(failed) => {
                lock(&self.exited).push(failed.child);
                let _ = self.freeze();
                let _ = std::fs::remove_file(&marker);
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
        self.started(&marker, exec)?;
        if drained.termination == drain::Termination::StartupCap {
            return Err(Box::new(Diagnostic::error(
                &code::CANNOT_START,
                "the time cap expired before workload exec could be confirmed",
            )));
        }
        Ok(ended)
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
    pub fn freeze(&self) -> fast_gate_diag::Result<Retire> {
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
                slice.as_ref().and_then(Slice::locate),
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
        let (mut retired, fault) = if let Some(slice) = slice.as_ref() {
            reap();
            lock(&self.charges)
                .if_exclusive(|| {
                    retire::slice_reaping(slice, self.grace, || tree::no_children().map(|_| ()))
                })
                .unwrap_or_else(|| retire::slice(slice, self.grace))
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
        let peak_bytes = lock(&self.slice).as_ref().and_then(Slice::peak_bytes);
        let retire = match self.retire_children() {
            Retire::Clean if self.forced.load(Ordering::Relaxed) => Retire::Killed,
            r => r,
        };
        let faults = std::mem::take(&mut *lock(&self.faults));
        Finished {
            peak_bytes,
            retire,
            faults,
        }
    }

    /// The startup shell leaves its marker only after its guard or acknowledgement check.
    /// If final exec returns, the shell clears the marker before exiting.
    fn started(&self, marker: &Path, program: &str) -> fast_gate_diag::Result<()> {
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
            Ok(_) => Err(error(format!(
                "`{program}` could not be executed; see {}",
                self.log_path.display()
            ))),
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

    /// Whether the children run in a measured cgroup slice.
    pub fn scoped(&self) -> bool {
        lock(&self.slice).is_some()
    }

    /// The full command line, and with a slice, the marker its check leaves once the child is
    /// seen inside the guard, named for this one start.
    /// Every setting the command gets on top of fast-gate's own environment: the target's, the
    /// runner's `extra`, and the slice's name.
    fn child_env(&self, extra: &[(String, String)]) -> Vec<(String, String)> {
        let mut env: Vec<(String, String)> = self
            .env
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .chain(extra.iter().cloned())
            .collect();
        if let Some(slice) = lock(&self.slice).as_ref() {
            env.push((SLICE_ENV.to_owned(), slice.name.clone()));
        }
        if self.work_check.is_some() && std::env::var_os("FG_TEMP_CONTROL").is_some() {
            env.retain(|(name, _)| !matches!(name.as_str(), "TMPDIR" | "FG_TEMP_CONTROL"));
        }
        env
    }

    /// The whole command line, the guard's marker, and the settings to start it with. Under a
    /// guard, the settings are carried past the guard's own programs, which run with fast-gate's
    /// environment alone, so a target's `PATH` or `LD_PRELOAD` cannot change the check.
    fn command_line(
        &self,
        argv: &[String],
        env: Vec<(String, String)>,
    ) -> fast_gate_diag::Result<ChildArgs> {
        let n = self.starts.fetch_add(1, Ordering::Relaxed);
        let marker = self.log_path.with_extension(format!("guard{n}"));
        let slice = lock(&self.slice);
        let (carried, mut env): (Vec<_>, Vec<_>) = env
            .into_iter()
            .partition(|(name, _)| slice.is_some() || scope::valid_name(name));
        let names: Vec<&str> = carried.iter().map(|(k, _)| k.as_str()).collect();
        let mut full = scope::start_prefix(slice.as_ref(), &marker, &names).map_err(|why| {
            if slice.is_some() {
                crate::guard::unavailable(&why)
            } else {
                Box::new(Diagnostic::error(&code::CANNOT_START, why))
            }
        })?;
        full.extend(self.wrap.iter().cloned());
        full.extend(argv.iter().cloned());
        // bash -p preserves non-shell Unix keys in the inherited environment. They cannot
        // bind a variable in the guard-off acknowledgement shell.
        env.extend(scope::guard_env(&carried));
        Ok((full, marker, env))
    }

    fn spawn(
        &self,
        full: &[String],
        env: &[(String, String)],
        deadline: Option<Instant>,
    ) -> fast_gate_diag::Result<Child> {
        let mut cmd = Command::new(&full[0]);
        cmd.args(&full[1..]);
        cmd.current_dir(&self.root)
            .envs(env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        if let Some(check) = &self.work_check {
            check(deadline, &mut || Ok(()))?;
        }
        let fault = |e: &std::io::Error| start_error(&full[0], e);
        owned::launch(
            || cmd.spawn(),
            |pid, authorize| {
                self.hold_producer(pid, deadline).map_err(|e| fault(&e))?;
                match &self.work_check {
                    Some(check) => check(deadline, authorize),
                    None => authorize(),
                }
            },
            fault,
        )
    }

    fn hold_producer(&self, pid: u32, deadline: Option<Instant>) -> std::io::Result<()> {
        let slice = lock(&self.slice);
        if let (Some(hold), Some(slice)) = (self.hold_unit, slice.as_ref()) {
            let scope = slice
                .producer_scope(pid, deadline)
                .map_err(std::io::Error::other)?;
            let parent = scope.parent().expect("verified producer slice");
            let units = [hold(parent, deadline), hold(&scope, deadline)];
            for unit in units {
                lock(&self.unit_checks).push(unit.map_err(std::io::Error::other)?);
            }
        }
        lock(&self.charges).starting(slice.as_ref().and_then(Slice::locate));
        Ok(())
    }

    /// Kills the tree of the child `pid`: every process in the slice, or with no slice the
    /// child's group and every other process of the targets' trees.
    fn kill_tree(&self, pid: u32) {
        if let Some(slice) = lock(&self.slice).as_ref()
            && slice.kill()
        {
            return;
        }
        let _ = nix::sys::signal::killpg(
            nix::unistd::Pid::from_raw(pid as i32),
            nix::sys::signal::Signal::SIGKILL,
        );
        match tree::kill_all() {
            Ok(true) => {}
            Ok(false) => self.fault(Diagnostic::error(
                &code::INTERRUPTED,
                "the process tree outlived the kill grace",
            )),
            Err(why) => self.fault(Diagnostic::error(&code::INTERRUPTED, why)),
        }
    }
}

fn confirm_reaped(retired: Retire, all_reaped: bool) -> Retire {
    if all_reaped { retired } else { Retire::Unknown }
}

fn start_error(program: &str, e: &std::io::Error) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::CANNOT_START,
        format!("`{program}` could not be started: {e}"),
    ))
}

#[cfg(test)]
mod log_tests {
    use super::*;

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
