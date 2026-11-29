//! Starting a target's children: under its `wrap` prefix, with its variables, from the project root,
//! in the target's cgroup slice, with every line of output in the target's log with secrets hidden.
//! A child that runs past its cap has its whole process tree killed, and a tree that outlives its
//! child is killed after a grace and reported, never taken as finished.

mod drain;
pub mod guard;
pub mod manager;
pub mod owned;
pub mod redact;
mod retire;
pub mod scope;
pub mod tree;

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

/// How a target's process tree ended, after its last child.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retire {
    /// Every process ended by itself.
    Clean,
    /// Processes were still running past the grace, and were killed.
    Killed,
    /// Processes were still running, and could not be killed or could not be seen.
    Unknown,
}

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
    /// What went wrong while the target's children ran that their ends do not show, such as a
    /// child not seen inside its guard or a log line that could not be written.
    faults: Mutex<Vec<Diagnostic>>,
    /// A log write failed, so the log the output points at is not whole.
    log_failed: AtomicBool,
    /// The children that exited, not yet reaped.
    exited: Mutex<Vec<Child>>,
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

impl Launcher {
    /// A launcher whose children log to `log_path` and, when `slice` is given, run in it.
    pub fn new(
        root: &Path,
        wrap: &[String],
        env: &BTreeMap<String, String>,
        log_path: &Path,
        slice: Option<Slice>,
    ) -> fast_gate_diag::Result<Self> {
        let log = File::create(log_path).map_err(|e| {
            Diagnostic::error(
                &code::CANNOT_START,
                format!("the log {} could not be created: {e}", log_path.display()),
            )
        })?;
        Ok(Self {
            root: root.to_owned(),
            wrap: wrap.to_vec(),
            env: env.clone(),
            log: Arc::new(Mutex::new(log)),
            log_path: log_path.to_owned(),
            redactor: Redactor::from_process(env),
            slice: Mutex::new(slice),
            grace: GRACE,
            forced: AtomicBool::new(false),
            starts: AtomicU32::new(0),
            faults: Mutex::new(Vec::new()),
            log_failed: AtomicBool::new(false),
            exited: Mutex::new(Vec::new()),
        })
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

    /// Hides secrets in an XML document, raw or escaped.
    pub fn redact_xml(&self, xml: &str) -> String {
        self.redactor.apply_xml(xml)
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
        let env = self.child_env(extra_env);
        let (full, marker, env) = self.command_line(argv, env);
        let shown: Vec<&str> = self.wrap.iter().chain(argv).map(String::as_str).collect();
        self.note(&format!("$ {}", shown.join(" ")));
        let limits = drain::Limits {
            cap,
            grace: self.grace,
        };
        limits
            .check()
            .map_err(|why| Box::new(Diagnostic::error(&code::CANNOT_START, why)))?;
        let started = Instant::now();
        let child = self.spawn(&full, &env)?;
        let pid = child.id();
        let mut drained = drain::wait(
            child,
            &limits,
            &mut |line| {
                if on_line(line) {
                    self.note(line);
                }
            },
            &mut |line| self.note(line),
            &mut || self.kill_tree(pid),
        );
        owned::hold_if_stopping();
        if let Some(child) = drained.child.take() {
            lock(&self.exited).push(child);
        }
        self.ended(&drained, started, marker.as_deref())
    }

    /// How a drained child ended, noted in the log. Leftovers that held its output mark the tree
    /// as forced, so it is never taken as retired by itself.
    fn ended(
        &self,
        drained: &drain::Drained,
        started: Instant,
        marker: Option<&Path>,
    ) -> fast_gate_diag::Result<Ended> {
        if drained.leftovers || drained.abandoned {
            self.forced.store(true, Ordering::Relaxed);
            self.note(
                "processes the child left behind held its output past the grace, and were killed",
            );
        }
        if let Err(d) = self.guard_started(marker) {
            self.fault(*d);
        }
        if let Some(why) = &drained.unseen {
            self.fault(Diagnostic::error(&code::INTERRUPTED, why.clone()));
        }
        let ended = Ended {
            exit: drained.exit,
            killed: drained.capped,
            wall: started.elapsed(),
        };
        self.note(&format!(
            "exit {:?} after {:.1}s",
            ended.exit,
            ended.wall.as_secs_f64()
        ));
        Ok(ended)
    }

    /// The slice's peak memory, how the tree ended, and every fault met, after the target's last
    /// child. Processes still running get the grace, then are killed.
    pub fn finish(&self) -> Finished {
        let forced = self.forced.load(Ordering::Relaxed);
        let reap = || {
            for child in std::mem::take(&mut *lock(&self.exited)) {
                owned::reap(child);
            }
        };
        // A slice is killed whole by its cgroup, never by a group ID, and an unreaped child stays
        // in it, so its children are reaped before it retires. With no slice, the children are
        // reaped only after the tree retired, so no group ID of theirs was free for another
        // process while the tree could still be killed by it.
        let (peak_bytes, retire) = match self.slice.lock().as_deref() {
            Ok(Some(slice)) => {
                reap();
                (slice.peak_bytes(), retire::slice(slice, self.grace))
            }
            Ok(None) => {
                let r = retire::tree(self.grace);
                reap();
                (None, r)
            }
            Err(_) => {
                reap();
                (None, Retire::Unknown)
            }
        };
        let retire = match retire {
            Retire::Clean if forced => Retire::Killed,
            r => r,
        };
        let faults = match self.faults.lock() {
            Ok(mut f) => std::mem::take(&mut *f),
            Err(poisoned) => std::mem::take(&mut *poisoned.into_inner()),
        };
        Finished {
            peak_bytes,
            retire,
            faults,
        }
    }

    /// With a slice, the child's check must have left its marker: it saw itself under the
    /// target's slice with the run's slice holding swap off before its command started. A missing
    /// marker means the command did not start, or `systemd-run` put it somewhere else.
    fn guard_started(&self, marker: Option<&Path>) -> fast_gate_diag::Result<()> {
        let Some(marker) = marker else {
            return Ok(());
        };
        match std::fs::remove_file(marker) {
            Ok(()) => Ok(()),
            Err(e) => {
                let name = self
                    .slice
                    .lock()
                    .ok()
                    .and_then(|s| s.as_ref().map(|s| s.name.clone()))
                    .unwrap_or_default();
                Err(crate::guard::unavailable(&format!(
                    "the child was not seen inside slice {name} with swap off before its command started ({e}); see {}",
                    self.log_path().display()
                )))
            }
        }
    }

    /// Whether the children run in a measured cgroup slice.
    pub fn scoped(&self) -> bool {
        self.slice.lock().is_ok_and(|s| s.is_some())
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
        if let Ok(guard) = self.slice.lock()
            && let Some(slice) = guard.as_ref()
        {
            env.push((SLICE_ENV.to_owned(), slice.name.clone()));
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
    ) -> (Vec<String>, Option<PathBuf>, Vec<(String, String)>) {
        let mut full = Vec::new();
        let mut marker = None;
        let mut start_env = env;
        if let Ok(guard) = self.slice.lock()
            && let Some(slice) = guard.as_ref()
        {
            let n = self.starts.fetch_add(1, Ordering::Relaxed);
            let m = self.log_path.with_extension(format!("guard{n}"));
            let names: Vec<&str> = start_env.iter().map(|(k, _)| k.as_str()).collect();
            full.extend(slice.prefix(&m, &names));
            start_env = scope::guard_env(&start_env);
            marker = Some(m);
        }
        full.extend(self.wrap.iter().cloned());
        full.extend(argv.iter().cloned());
        (full, marker, start_env)
    }

    fn spawn(&self, full: &[String], env: &[(String, String)]) -> fast_gate_diag::Result<Child> {
        let mut cmd = Command::new(&full[0]);
        cmd.args(&full[1..])
            .current_dir(&self.root)
            .envs(env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        owned::launch(|| cmd.spawn()).map_err(|e| start_error(&full[0], &e))
    }

    /// Kills the tree of the child `pid`: every process in the slice, or with no slice the
    /// child's group and every other process of the targets' trees.
    fn kill_tree(&self, pid: u32) {
        if let Ok(Some(slice)) = self.slice.lock().as_deref()
            && slice.kill()
        {
            return;
        }
        let _ = nix::sys::signal::killpg(
            nix::unistd::Pid::from_raw(pid as i32),
            nix::sys::signal::Signal::SIGKILL,
        );
        let _ = tree::kill_all();
    }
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
        let launcher = Launcher::new(
            Path::new("/"),
            &[],
            &BTreeMap::new(),
            Path::new("/dev/full"),
            None,
        )
        .expect("the device opens");
        launcher.note("one");
        launcher.note("two");
        let faults = launcher.finish().faults;
        assert_eq!(faults.len(), 1, "{faults:?}");
        assert_eq!(faults[0].exit_code(), 3);
    }
}
