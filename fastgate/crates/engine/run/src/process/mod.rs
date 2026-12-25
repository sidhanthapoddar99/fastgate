//! Starting a target's children: under its `wrap` prefix, with its variables, from the project root,
//! in the target's cgroup slice, with every line of output in the target's log with secrets hidden.
//! A child that runs past its cap has its whole process tree killed, and a tree that outlives its
//! child is killed after a grace and reported, never taken as finished.

mod apart;
pub use apart::Apart;
mod ask;
pub mod busy;
mod charges;
pub mod clock;
mod file_launch;
pub(crate) use file_launch::FileLog;
pub(crate) use file_launch::finish_case_group;
pub use file_launch::{NativeCase, NativeRan};
mod launch;
mod on;
pub(crate) mod quiet;
use fastgate_base::sync::lock;
use launch::ChildArgs;
pub mod redact;
mod texts;
mod work;
use charges::Charges;
pub use on::On;
pub use work::{CompilerJobs, Phases};
/// A target's cgroup slice, as the platform has one; where none does, no target holds one.
pub(crate) mod scope {
    pub(crate) use fastgate_exec::producer::Slice;
}
use fastgate_exec::isolation::{HoldEvidence, Unit};
use fastgate_exec::process::{Retire, left::Left, owned, room};
use fastgate_exec::process::{capture::ByteBudget, drain, writes::Usage};
use fastgate_exec::producer::{Home, Producer, Sharing};

use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_store::logs::TextLog;
use redact::Redactor;
use scope::Slice;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::case::CaseId;
use crate::database::Copy;

/// The home of target `index`, or of its `part`, inside the run's unit, for a target whose
/// producers each run in a case home nested in it; `None` when the run's unit gives none.
pub(crate) fn target_home(run: Option<&Unit>, index: usize, part: Option<usize>) -> Option<Home> {
    Home::target(run, index, part, launcher_grace())
}

fn launcher_grace() -> Duration {
    fastgate_exec::process::retirement_grace()
}

/// Starts one target's children.
pub struct Launcher {
    root: PathBuf,
    wrap: Vec<String>,
    env: BTreeMap<String, String>,
    /// Prefixes of variables whose names a shell cannot export, passed through `env` after the
    /// guard.
    unexported_env: Vec<&'static str>,
    removed_env: Vec<&'static str>,
    /// The names that the config sets for this target.
    own_env: BTreeSet<String>,
    isolated_environment: bool,
    log: Arc<Mutex<TextLog>>,
    log_path: PathBuf,
    file_markers: Option<PathBuf>,
    /// The one test that each start of this launcher is, such as a file of a per-file target.
    whole: Option<CaseId>,
    /// The secrets the log and the output hide: the run's, and those of each database copy that
    /// a case got since.
    redactor: Mutex<Arc<Redactor>>,
    /// Where the target's producers start, are killed and retire: its slice, or with the guard
    /// off the run's own process groups.
    home: Home,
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
    /// The longest wait for what a command or a case left running.
    left: Mutex<Option<Left>>,
    work_check: Option<crate::machine::WorkCheck>,
    /// How long all the starts of the target together may wait until the machine has room for them.
    room_limit: Duration,
    lease_slice: Option<PathBuf>,
    hold_unit: Option<HoldEvidence>,
    /// A log write failed, so the log the output points at is not whole.
    log_failed: AtomicBool,
    /// The children that exited, not yet reaped.
    exited: Mutex<Vec<fastgate_exec::producer::Exited>>,
    charges: Mutex<Charges>,
    // Private to the borrower. Hooks and recovery see only the base launch environment.
    exports: BTreeMap<String, String>,
    connections: Option<Arc<Copy>>,
    /// What each launch gets for its own.
    requests: Option<Arc<crate::requested::Requests>>,
    loss: Vec<Arc<AtomicBool>>,
    pub(crate) resource_deadline: Option<Instant>,
    /// What the target's children did, by kind of work, shared with its CPU sampler.
    work: Arc<work::Work>,
    /// The most memory that a command in a home of its own held, where the target's own home does
    /// not count it.
    apart_peak: AtomicU64,
    /// Set once a retirement could not be shown, and never cleared: a later look that finds
    /// nothing left to check proves nothing about what the first one missed.
    unproven: AtomicBool,
    /// Set while [`Launcher::apart`] owns the retirement of what this launcher starts, so a failed
    /// start leaves it to that one freeze.
    deferred: AtomicBool,
}

/// What a launcher saw once the target's last child ended.
#[derive(Debug)]
pub struct Finished {
    /// The slice's peak memory, when a cgroup measured it.
    pub peak_bytes: Option<u64>,
    pub retire: Retire,
    /// Every fault the launcher met, in order.
    pub faults: Vec<Diagnostic>,
    /// The longest wait for what one of its commands or cases left running.
    pub left: Option<Left>,
}

/// How one child ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ended {
    /// The exit status; `None` when a signal ended it, or when it ran past its cap.
    pub exit: Option<i32>,
    /// The signal that ended it, by number.
    pub signal: Option<i32>,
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

/// Whether a child must end now, before its time is up.
pub type Stop<'a> = &'a dyn Fn() -> bool;

/// A discovery command has no test binding. A consumer may also
/// carry a private database copy supplied by the broker.
enum Binding<'a> {
    Tool,
    Test(&'a [(String, String)], Option<&'a Copy>),
    /// A build of the tests, which yields the CPU to the cases beside it.
    Build(&'a [(String, String)], Option<&'a Opening>),
}

/// A program that starts after the target's `wrap` and then becomes the command.
pub struct Opening {
    /// Its words, which start right before those of the command.
    pub words: Vec<String>,
    /// The variables that it sets itself. The `wrap` starts without them, so one that is there
    /// afterwards is the `wrap`'s own.
    pub sets: &'static [&'static str],
}

enum RunOutput<'a> {
    Lines {
        stdout: &'a mut dyn FnMut(&str) -> bool,
        stderr: &'a mut dyn FnMut(&str),
    },
    Bounded(drain::Bounded, Option<Stop<'a>>),
}

impl<'a> RunOutput<'a> {
    fn bounded(
        bytes: usize,
        out: Option<drain::Watch>,
        err: drain::Watch,
        stop: Option<Stop<'a>>,
    ) -> Self {
        let budget = ByteBudget::new(bytes);
        let err = Some(err);
        Self::Bounded(drain::Bounded { budget, out, err }, stop)
    }
}

impl Launcher {
    /// A launcher whose children log to `name` in `folder` and, when `slice` is given, run in it.
    /// It hides what `redactor` hides, and the secrets of `env` too.
    pub fn new(
        root: &Path,
        wrap: &[String],
        env: &BTreeMap<String, String>,
        (folder, name): (&Folder, &str),
        slice: Option<Slice>,
        share: &dyn crate::machine::Share,
        redactor: &Redactor,
    ) -> fastgate_diag::Result<Self> {
        let log = file_launch::new_log(folder, name, share)?;
        Ok(Self::with_shared_log(
            root,
            wrap,
            env,
            folder.path().join(name),
            Arc::new(Mutex::new(log)),
            slice,
            redactor,
        ))
    }

    #[cfg(test)]
    pub(crate) fn with_log(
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
            &Redactor::default(),
        )
    }

    fn with_shared_log(
        root: &Path,
        wrap: &[String],
        env: &BTreeMap<String, String>,
        log_path: PathBuf,
        log: Arc<Mutex<TextLog>>,
        slice: Option<Slice>,
        redactor: &Redactor,
    ) -> Self {
        let launcher = Self {
            root: root.to_owned(),
            wrap: wrap.to_vec(),
            env: env.clone(),
            unexported_env: Vec::new(),
            removed_env: Vec::new(),
            own_env: BTreeSet::new(),
            isolated_environment: false,
            log,
            log_path,
            file_markers: None,
            whole: None,
            redactor: Mutex::new(Arc::new(redactor.clone())),
            home: Home::own(slice, launcher_grace()).for_launcher(),
            grace: launcher_grace(),
            forced: AtomicBool::new(false),
            starts: AtomicU32::new(0),
            launched: AtomicBool::new(false),
            faults: Mutex::new(Vec::new()),
            left: Mutex::new(None),
            work_check: None,
            room_limit: Duration::MAX,
            lease_slice: None,
            hold_unit: None,
            log_failed: AtomicBool::new(false),
            exited: Mutex::new(Vec::new()),
            charges: Mutex::new(Charges::new()),
            exports: BTreeMap::new(),
            connections: None,
            requests: None,
            loss: Vec::new(),
            resource_deadline: None,
            work: Arc::default(),
            apart_peak: AtomicU64::new(0),
            unproven: AtomicBool::new(false),
            deferred: AtomicBool::new(false),
        };
        launcher.hide(env);
        launcher
    }

    /// A supervised sibling stays up through the test. The caller proves
    /// the whole tree empty once every sibling has joined.
    pub(crate) fn borrowing(
        mut self,
        exports: BTreeMap<String, String>,
        until: Instant,
        loss: Vec<Arc<AtomicBool>>,
    ) -> Self {
        self.loss = loss;
        let (exports, connections) = self.resource_env(exports);
        (self.exports, self.connections) = (exports, connections.map(Arc::new));
        self.resource_deadline = Some(until);
        self
    }

    /// Split a binding once. Database outputs also fence inherited
    /// settings, including settings supplied by a native runner. What the
    /// config sets itself stays, because nobody's shell leads there.
    pub(crate) fn resource_env(
        &self,
        exports: BTreeMap<String, String>,
    ) -> (BTreeMap<String, String>, Option<Copy>) {
        self.hide(&exports);
        if exports
            .iter()
            .any(|(name, value)| fastgate_base::env::leads_to_database(name, value))
        {
            let mut binding = Copy::none(&self.launch_env());
            binding.removed.retain(|name| !self.own_env.contains(name));
            binding.set = exports;
            (BTreeMap::new(), Some(binding))
        } else {
            (exports, None)
        }
    }

    /// Each launch gets values of its own for what `run` asks for.
    pub(crate) fn asking(mut self, run: &fastgate_workspace::config::Run, root: &Path) -> Self {
        self.requests = crate::requested::Requests::of(run, root).map(Arc::new);
        self
    }

    fn redactor(&self) -> Arc<Redactor> {
        Arc::clone(&lock(&self.redactor))
    }

    /// Variables whose names start with one of `prefixes` and that a shell cannot export reach
    /// the command through `env` after the guard.
    pub fn with_unexported_env(mut self, prefixes: Vec<&'static str>) -> Self {
        self.unexported_env = prefixes;
        self
    }

    pub(crate) fn with_removed_env(mut self, names: Vec<&'static str>) -> Self {
        self.removed_env = names;
        self
    }

    pub(crate) fn with_own_env(mut self, env: &BTreeMap<String, String>) -> Self {
        self.own_env = env.keys().cloned().collect();
        self
    }

    pub(crate) fn with_isolated_environment(mut self, isolated: bool) -> Self {
        self.isolated_environment = isolated;
        self
    }

    /// Every start waits until the machine has room for it by the check of the run's `share`, and all
    /// of them together for `limit` at most, the target's own timeout. No time of the target need
    /// show such a wait, so its log says it.
    pub(crate) fn with_share(mut self, share: &dyn crate::machine::Share, limit: Duration) -> Self {
        // The log is published once no launcher holds it any more, so this does not hold it.
        let (work, log) = (Arc::clone(&self.work), Arc::downgrade(&self.log));
        self.work_check = share.work_check(Box::new(move |told| {
            work.waits.hear(told);
            if let room::Told::Over(room) = told
                && let Some(log) = log.upgrade()
            {
                // The next line that cannot be written is a fault of the target.
                let _ = writeln!(lock(&log), "{}", room::said(room));
            }
        }));
        self.room_limit = limit;
        self
    }

    /// Cases run under the lease's own unit when it is given.
    pub(crate) fn with_lease_slice(mut self, lease: Option<&Unit>) -> Self {
        self.lease_slice = lease.and_then(Unit::dir).map(Path::to_path_buf);
        self
    }

    /// Producers start in the home the run's unit gives target `index`, or its `part`, when it
    /// gives one: the same slice the launcher was made with, or a test build's fake unit.
    pub(crate) fn in_unit(mut self, run: Option<&Unit>, index: usize, part: Option<usize>) -> Self {
        if let Some(home) = Home::target(run, index, part, self.grace) {
            self.home = home.for_launcher();
        }
        self
    }

    /// Producers start in `home`, made by the caller: a case's home nested in its target's.
    pub(crate) fn in_home(mut self, home: Home) -> Self {
        self.home = home;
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
        let redactor = self.redactor();
        let written = match self.log.lock() {
            Ok(mut f) => writeln!(f, "{}", redactor.apply(line)).map_err(|e| e.to_string()),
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
        lock(&self.faults).push(d);
    }

    /// Hides secrets in `text`.
    pub fn redact(&self, text: &str) -> String {
        self.redactor().apply(text)
    }

    /// Runs `argv` under the target's guard and waits for it. Each stdout line goes to `on_line`
    /// and, unless it returns `false`, to the log; stderr goes to the log. Past `cap`, the whole
    /// tree is killed.
    pub fn run(
        &self,
        argv: &[String],
        extra_env: &[(String, String)],
        cap: Duration,
        on_line: &mut dyn FnMut(&str) -> bool,
    ) -> fastgate_diag::Result<Ended> {
        self.run_observed(argv, extra_env, cap, on_line, &mut |_| {})
    }

    /// Ask a tool under the same guard without handing it the test's resources.
    pub fn run_tool(
        &self,
        argv: &[String],
        cap: Duration,
        on_line: &mut dyn FnMut(&str) -> bool,
    ) -> fastgate_diag::Result<Ended> {
        self.run_lines(argv, Binding::Tool, cap, on_line, &mut |_| {})
    }

    pub fn run_observed(
        &self,
        argv: &[String],
        extra_env: &[(String, String)],
        cap: Duration,
        on_line: &mut dyn FnMut(&str) -> bool,
        on_err: &mut dyn FnMut(&str),
    ) -> fastgate_diag::Result<Ended> {
        self.run_lines(argv, Binding::Test(extra_env, None), cap, on_line, on_err)
    }

    /// What every launch of this launcher starts from: the run's variables (the target's, the
    /// run's folder, the lease and what the target's language adds), over fastgate's own unless
    /// isolated, less the names it removes. A test database's hooks start from the same, so a hook
    /// sees what its case sees and nothing the pass key misses.
    pub fn launch_env(&self) -> fastgate_base::env::LaunchEnv {
        fastgate_base::env::LaunchEnv {
            set: self.env.clone(),
            isolated: self.isolated_environment,
            removed: self
                .removed_env
                .iter()
                .map(|&name| name.to_owned())
                .collect(),
        }
    }

    /// The launches of this launcher that run on `copy` of the target's test database, the one
    /// launch each `copy` is made for. `None` binds nothing.
    pub fn on<'c>(&'c self, copy: Option<&'c Copy>) -> On<'c> {
        On {
            launcher: self,
            copy,
        }
    }

    fn run_lines(
        &self,
        argv: &[String],
        env: Binding<'_>,
        cap: Duration,
        on_line: &mut dyn FnMut(&str) -> bool,
        on_err: &mut dyn FnMut(&str),
    ) -> fastgate_diag::Result<Ended> {
        self.run_producer(
            argv,
            env,
            cap,
            RunOutput::Lines {
                stdout: &mut |line| on_line(line_text(line)),
                stderr: &mut |line| on_err(line_text(line)),
            },
        )
        .map(|run| run.end)
    }

    /// Captures both streams without writing the raw producer output to the shared log. `err` sees
    /// each piece of its stream the moment it is read, so a runner can time what its tool printed
    /// while it still runs. The child ends as soon as `stop` says so.
    pub fn run_bounded(
        &self,
        argv: &[String],
        extra_env: &[(String, String)],
        cap: Duration,
        bytes: usize,
        err: drain::Watch,
        stop: Option<Stop<'_>>,
    ) -> fastgate_diag::Result<Captured> {
        let output = RunOutput::bounded(bytes, None, err, stop);
        self.run_producer(argv, Binding::Test(extra_env, None), cap, output)
    }

    /// [`Launcher::run_bounded`] for a build of the tests, which yields the CPU to the cases that
    /// run beside it. `out` sees its stream as it comes too, so a runner can act on its records.
    pub fn run_build(
        &self,
        (opening, argv): (Option<&Opening>, &[String]),
        extra_env: &[(String, String)],
        cap: Duration,
        bytes: usize,
        out: drain::Watch,
        err: drain::Watch,
    ) -> fastgate_diag::Result<Captured> {
        let output = RunOutput::bounded(bytes, Some(out), err, None);
        self.run_producer(argv, Binding::Build(extra_env, opening), cap, output)
    }

    fn run_producer(
        &self,
        argv: &[String],
        binding: Binding<'_>,
        cap: Duration,
        output: RunOutput<'_>,
    ) -> fastgate_diag::Result<Captured> {
        let Some(program) = argv.first() else {
            return Err(Diagnostic::error(&code::CANNOT_START, texts::NO_EXECUTABLE).boxed());
        };
        let exec = self.wrap.first().unwrap_or(program);
        self.wait_for_room()?;
        let _runs = clock::running();
        let _runs_now = self.whole.as_ref().map(|id| self.work.running.during(id));
        let started = Instant::now();
        let cap = self.resource_deadline.map_or(cap, |until| {
            cap.min(until.saturating_duration_since(started))
        });
        let limits = drain::Limits {
            cap: Some(cap),
            grace: self.grace,
        };
        limits
            .check()
            .map_err(|why| Diagnostic::error(&code::CANNOT_START, why).boxed())?;
        let deadline = started.checked_add(cap);
        self.note(&format!("$ {program}"));
        // Marked before the start: a start can fail after its process began, so the freeze checks
        // the home rather than trusting that nothing ran.
        self.launched.store(true, Ordering::Relaxed);
        let (args, producer, _given) = self.start_producer(argv, binding, deadline)?;
        let pid = producer.id();
        let mut holder = None;
        let mut kill = || {
            let workload_exec = self.home.workload_observed(pid, &args.marker);
            holder = self.home.first_program();
            self.kill_tree();
            workload_exec
        };
        let bounded = matches!(&output, RunOutput::Bounded(..));
        let mut loss = || {
            if self.loss.iter().any(|flag| flag.load(Ordering::Acquire)) {
                drain::Observation::Stop
            } else {
                drain::Observation::Waiting
            }
        };
        let drained = match output {
            RunOutput::Lines { stdout, stderr } => drain::wait_observed(
                producer,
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
                (!self.loss.is_empty())
                    .then_some(&mut loss as &mut dyn FnMut() -> drain::Observation),
            ),
            RunOutput::Bounded(output, stop) => {
                let mut watch = || {
                    if stop.is_some_and(|stop| stop()) {
                        drain::Observation::Stop
                    } else {
                        loss()
                    }
                };
                let observe = (stop.is_some() || !self.loss.is_empty())
                    .then_some(&mut watch as &mut dyn FnMut() -> drain::Observation);
                drain::capture(producer, &limits, started, output, &mut kill, observe)
            }
        };
        owned::hold_if_stopping();
        let mut drained = match drained {
            Ok(drained) => drained,
            Err(failed) => {
                lock(&self.exited).push(failed.child);
                if !self.deferred.load(Ordering::Relaxed) {
                    let _ = self.freeze();
                }
                let _ = std::fs::remove_file(&args.marker);
                return Err(Diagnostic::error(&code::CANNOT_START, failed.why).boxed());
            }
        };
        match drained.child.take() {
            Some(child) => lock(&self.exited).push(child),
            // Its leader was never handed back, so nothing can show that it ended.
            None => {
                self.unproven.store(true, Ordering::Relaxed);
                self.note("fastgate: the command's leader process was not handed back");
            }
        }
        if drained.abandoned || drained.unseen.is_some() {
            lock(&self.charges).retired(None, false);
        }
        let capture_fault = if bounded { drained.unread.take() } else { None };
        let ended = self.ended(&drained, started, holder);
        self.started(&args.marker, exec)?;
        if let Some(why) = capture_fault {
            return Err(Diagnostic::error(&code::CANNOT_START, why).boxed());
        }
        if drained.termination == drain::Termination::StartupCap {
            return Err(Diagnostic::error(&code::CANNOT_START, texts::STARTUP_CAP).boxed());
        }
        let [stdout, stderr] = drained.take_captured();
        Ok(Captured {
            end: ended,
            stdout,
            stderr,
        })
    }

    /// Waits until the machine has room for the next start.
    fn wait_for_room(&self) -> fastgate_diag::Result<()> {
        let _waits = clock::waiting();
        let check = self.work_check.as_deref().map(|check| check as _);
        let until = Instant::now().checked_add(self.room_limit);
        let until = self.work.waits.left(until).into_iter();
        // The target's services end at their own deadline, whatever its command waits for.
        room::wait_for_room(check, until.chain(self.resource_deadline).min())
    }

    fn start_producer(
        &self,
        argv: &[String],
        binding: Binding<'_>,
        deadline: Option<Instant>,
    ) -> fastgate_diag::Result<(ChildArgs, Producer, Option<crate::requested::Given<'_>>)> {
        let (low, opening) = match binding {
            Binding::Build(_, opening) => (true, opening),
            Binding::Tool | Binding::Test(..) => (false, None),
        };
        let given = match binding {
            Binding::Test(extra_env, copy) => self.given(extra_env, copy)?,
            Binding::Tool | Binding::Build(..) => None,
        };
        let filled = given.as_ref().map(|given| given.words(argv));
        let argv = filled.as_deref().unwrap_or(argv);
        let (env, removed) = match binding {
            Binding::Tool => (self.child_env(&[]), self.removed_env.clone()),
            Binding::Test(extra_env, copy) => self.bound_env(extra_env, copy, given.as_ref()),
            Binding::Build(extra_env, opening) => self.build_env(extra_env, opening),
        };
        let words = opening.map_or(&[][..], |opening| &opening.words[..]);
        let args = self.command_line((words, argv), env, &removed, low)?;
        match self.spawn(&args, deadline) {
            Ok(producer) => Ok((args, producer, given)),
            Err(error) => {
                lock(&self.charges).retired(None, false);
                Err(error)
            }
        }
    }

    /// How a drained child ended, noted in the log. Leftovers that held its output mark the tree
    /// as forced, so it is never taken as retired by itself.
    fn ended(&self, drained: &drain::Drained, started: Instant, holder: Option<String>) -> Ended {
        if drained.termination == drain::Termination::PipeGrace || drained.abandoned {
            self.forced.store(true, Ordering::Relaxed);
            self.note(texts::LEFT_BEHIND);
            self.keep_left(Some(Left {
                waited_ms: fastgate_base::time::millis(self.grace),
                program: holder,
                stopped: true,
                case: None,
            }));
        }
        for why in [&drained.unseen, &drained.unread].into_iter().flatten() {
            self.fault(Diagnostic::error(&code::INTERRUPTED, why.clone()));
        }
        let killed = drained.termination == drain::Termination::WorkloadCap;
        let ended = Ended {
            // A command can still end by itself between its cap and the kill. That is no result.
            exit: drained.exit.filter(|_| !killed),
            signal: drained.signal,
            killed,
            wall: drained.wall.unwrap_or_else(|| started.elapsed()),
        };
        self.note(&texts::exit_line(drained.exit, ended.wall));
        ended
    }

    /// Finishes a producer before anything can read its outputs or start a new producer. The
    /// idle case supervisors this process keeps between cases end first when the proof covers
    /// the whole tree they live in.
    pub fn freeze(&self) -> fastgate_diag::Result<Retire> {
        if self.sharing() == Sharing::Exclusive
            && let Err(why) = fastgate_exec::process::native_case::retire_idle()
        {
            self.forced.store(true, Ordering::Relaxed);
            self.unproven.store(true, Ordering::Relaxed);
            return Err(Box::new(Diagnostic::error(
                &code::INTERRUPTED,
                format!("{}: {why}", texts::not_retired(Retire::Unknown)),
            )));
        }
        let retire = self.retire_children();
        if retire == Retire::Clean {
            return Ok(retire);
        }
        self.forced.store(true, Ordering::Relaxed);
        if retire == Retire::Unknown {
            let why = texts::not_retired(retire);
            return Err(Box::new(Diagnostic::error(&code::INTERRUPTED, why)));
        }
        Ok(retire)
    }

    /// Ends what the target's cases left beside their own trees, such as a process of a database
    /// hook, once every case has joined. [`Launcher::finish`] then tells it as it tells what a
    /// command left.
    pub fn finish_cases(&self) {
        let settled = finish_case_group();
        self.keep_left(settled.left);
        for why in settled.faults {
            self.fault(Diagnostic::error(&code::INTERRUPTED, why));
        }
        match settled.retire {
            Retire::Clean => {}
            Retire::Killed => self.forced.store(true, Ordering::Relaxed),
            Retire::Unknown => self.unproven.store(true, Ordering::Relaxed),
        }
    }

    /// Notes a wait in the log, and keeps the longest one for the report.
    fn keep_left(&self, left: Option<Left>) {
        let Some(left) = left else { return };
        self.note(&left.said("the target"));
        self.keep_longest(left);
    }

    /// Keeps the wait for the report, for a process of the target that no row of a case tells of.
    pub fn keep_longest(&self, left: Left) {
        let mut kept = lock(&self.left);
        if kept
            .as_ref()
            .is_none_or(|kept| kept.waited_ms < left.waited_ms)
        {
            *kept = Some(left);
        }
    }

    /// Reaps the exited children and proves their tree retired, charges what it wrote, then
    /// reads its units' kill evidence. Each fault is the target's, in the order it was met.
    fn retire_children(&self) -> Retire {
        worst_so_far(&self.unproven, self.retire_launched())
    }

    fn retire_launched(&self) -> Retire {
        if !self.launched.load(Ordering::Relaxed) {
            return Retire::Clean;
        }
        let exited = std::mem::take(&mut *lock(&self.exited));
        let settle = || {
            let charges = lock(&self.charges);
            self.home.settle(exited, self.sharing(), charges.window())
        };
        let settled = match self.sharing() {
            Sharing::Exclusive => quiet::proof(settle),
            Sharing::SeparateCase => settle(),
        };
        if let Some(note) = self.home.take_retirement_note() {
            self.note(&note);
        }
        self.keep_left(settled.left);
        for why in settled.faults {
            self.fault(Diagnostic::error(&code::INTERRUPTED, why));
        }
        lock(&self.charges).retired(
            self.home.locate().as_deref(),
            settled.reaped && settled.retire != Retire::Unknown,
        );
        for why in self.home.conclude(settled.retire) {
            self.fault(Diagnostic::error(&code::INTERRUPTED, why));
        }
        settled.retire
    }

    /// A file launch's case, or a command in a home of its own, shares the enclosing tree with its
    /// siblings; its coordinator proves the whole tree once every one of them joined.
    fn sharing(&self) -> Sharing {
        if self.file_markers.is_some() || self.resource_deadline.is_some() {
            Sharing::SeparateCase
        } else {
            Sharing::Exclusive
        }
    }

    /// The target's latest complete write observation, after its producers have retired.
    pub fn writes(&self) -> Result<Usage, &'static str> {
        lock(&self.charges).usage()
    }

    /// The slice's peak memory, retirement and faults, after the last producer.
    pub fn finish(&self) -> Finished {
        let apart = Some(self.apart_peak.load(Ordering::Relaxed)).filter(|peak| *peak > 0);
        let peak_bytes = self.home.sample().peak_bytes.max(apart);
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
            left: lock(&self.left).take(),
        }
    }

    /// The startup shell leaves its marker only after its guard or acknowledgement check.
    /// If final exec returns, the shell clears the marker before exiting.
    fn started(&self, marker: &Path, program: &str) -> fastgate_diag::Result<()> {
        use fastgate_exec::producer::{StartFault, confirm_started};
        let error = |why: String| Diagnostic::error(&code::CANNOT_START, self.redact(&why)).boxed();
        confirm_started(self.home.placement(), marker, self.scoped()).map_err(|fault| match fault {
            StartFault::MarkerKept(why) => error(texts::marker_kept(marker, why)),
            StartFault::NotExecuted => self.not_executed(program),
            StartFault::Unplaced(why) => {
                fastgate_exec::process::guard::unavailable(&texts::unplaced(why, &self.log_path))
            }
            StartFault::Unstarted(why) => error(texts::unstarted(program, why, &self.log_path)),
        })
    }

    fn not_executed(&self, program: &str) -> Box<Diagnostic> {
        let why = texts::not_executed(program, &self.log_path);
        Diagnostic::error(&code::CANNOT_START, self.redact(&why))
            .next(fastgate_exec::producer::texts::INSTALL)
            .boxed()
    }

    /// Whether the children run in a measured cgroup slice.
    pub fn scoped(&self) -> bool {
        self.home.scoped()
    }
}

fn line_text(line: &str) -> &str {
    line.trim_end_matches(['\n', '\r'])
}

#[cfg(all(test, target_os = "linux"))]
mod pins;

/// Whether the run's lease supplies a fresh temporary folder even for identical runs.
pub(crate) fn metered_tmpdir() -> bool {
    std::env::var_os(fastgate_base::env::TEMP_CONTROL_ENV).is_some()
}

/// Windows reads a variable's name without regard to case, so there the launcher finds a
/// configured name in any spelling, with fastgate's own environment shut out too; elsewhere only
/// the exact name counts.
#[cfg(test)]
#[test]
fn a_configured_name_is_found_as_the_platform_compares_names() {
    let dir = tempfile::tempdir().expect("a folder");
    let log = dir.path().join("log");
    let file = std::fs::File::create(&log).expect("a log");
    let value = "C:\\end.targets".to_owned();
    let env = BTreeMap::from([("AFTERMICROSOFTNETSDKTARGETS".to_owned(), value.clone())]);
    let launcher = Launcher::with_log(dir.path(), &[], &env, log, TextLog::new(file), None)
        .with_isolated_environment(true);
    let name = "AfterMicrosoftNETSdkTargets";
    assert_eq!(launcher.configured_as(name, true), Some(value.as_str()));
    assert_eq!(launcher.configured_as(name, false), None);
    let host = fastgate_base::env::NAMES_FOLD_CASE;
    assert_eq!(
        launcher.configured_environment(name),
        launcher.configured_as(name, host)
    );
    let exact = launcher.configured_as("AFTERMICROSOFTNETSDKTARGETS", false);
    assert_eq!(exact, Some(value.as_str()));
    assert_eq!(
        launcher.variable(name).as_deref(),
        launcher.configured_as(name, host)
    );
}

#[cfg(all(test, target_os = "linux"))]
mod log_tests {
    use super::*;

    #[test]
    fn the_production_retirement_grace_is_ten_seconds() {
        assert_eq!(launcher_grace(), Duration::from_secs(10));
    }

    #[test]
    fn a_command_that_ended_by_itself_past_its_cap_has_no_exit_code_to_trust() {
        let log = TextLog::new(std::fs::File::open("/dev/null").expect("/dev/null"));
        let root = Path::new("/");
        let launcher = Launcher::with_log(root, &[], &BTreeMap::new(), root.into(), log, None);
        let mut drained = drain::Drained::default();
        drained.exit = Some(0);
        assert_eq!(launcher.ended(&drained, Instant::now(), None).exit, Some(0));
        drained.termination = drain::Termination::WorkloadCap;
        let ended = launcher.ended(&drained, Instant::now(), None);
        assert_eq!((ended.exit, ended.killed), (None, true));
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

#[cfg(test)]
#[test]
fn a_launcher_hides_the_secrets_of_the_run_of_its_environment_and_of_what_it_borrows() {
    let dir = tempfile::tempdir().expect("a folder");
    let vars = |name: &str, value: &str| BTreeMap::from([(name.to_owned(), value.to_owned())]);
    let file = std::fs::File::create(dir.path().join("log")).expect("a log");
    let launcher = Launcher::with_shared_log(
        dir.path(),
        &[],
        &vars("OWN_TOKEN", "own-secret"),
        dir.path().join("log"),
        Arc::new(Mutex::new(TextLog::new(file))),
        None,
        &Redactor::from_vars([("RUN_TOKEN", "run-secret")]),
    )
    .borrowing(
        vars("API", "http://u:lent-secret@h"),
        Instant::now(),
        Vec::new(),
    );
    let mut copy = Copy::none(&launcher.launch_env());
    copy.set = vars("DATABASE_URL", "copy-secret");
    launcher.bound_env(&[], Some(&copy), None);
    let shown = launcher.redact("run-secret own-secret lent-secret copy-secret plain");
    assert_eq!(shown, "[redacted] [redacted] [redacted] [redacted] plain");
}

#[cfg(test)]
#[test]
fn database_hooks_and_registration_do_not_inherit_resource_exports() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("log");
    let file = std::fs::File::create(&log).unwrap();
    let env = BTreeMap::from([("PRIVATE_FILE".to_owned(), "one-use".to_owned())]);
    let launcher = Launcher::with_log(
        dir.path(),
        &[],
        &BTreeMap::new(),
        log,
        TextLog::new(file),
        None,
    )
    .borrowing(env, Instant::now(), Vec::new());
    assert!(
        launcher
            .bound_env(&[], None, None)
            .0
            .contains(&("PRIVATE_FILE".into(), "one-use".into()))
    );
    let mut broker = Copy::none(&launcher.launch_env());
    broker.set.insert("DATABASE_URL".into(), "broker".into());
    let (child, _) = launcher.bound_env(&[], Some(&broker), None);
    assert!(child.contains(&("PRIVATE_FILE".into(), "one-use".into())));
    assert!(child.contains(&("DATABASE_URL".into(), "broker".into())));
    let hooks = launcher.launch_env();
    assert!(!hooks.set.contains_key("PRIVATE_FILE"));
    let registration = hooks.recorded([]);
    assert!(!registration.launch.set.contains_key("PRIVATE_FILE"));
    assert!(registration.withheld.is_empty());
}

/// `now`, unless a retirement before it could not be shown: then every later one is unknown too,
/// because a look that finds nothing left proves nothing about what the first one missed.
fn worst_so_far(unproven: &AtomicBool, now: Retire) -> Retire {
    if now == Retire::Unknown {
        unproven.store(true, Ordering::Relaxed);
    }
    if unproven.load(Ordering::Relaxed) {
        Retire::Unknown
    } else {
        now
    }
}

#[cfg(test)]
#[test]
fn a_retirement_that_could_not_be_shown_stays_unknown() {
    let unproven = AtomicBool::new(false);
    assert_eq!(worst_so_far(&unproven, Retire::Killed), Retire::Killed);
    assert_eq!(worst_so_far(&unproven, Retire::Unknown), Retire::Unknown);
    assert_eq!(
        worst_so_far(&unproven, Retire::Clean),
        Retire::Unknown,
        "the second look found nothing"
    );
}
