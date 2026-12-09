//! Run producers through the platform process-tree supervisor.

#[path = "busy.rs"]
pub mod busy;
#[path = "file_launch.rs"]
mod file_launch;
#[path = "redact.rs"]
pub mod redact;
pub use fastgate_exec::process::{Retire, guard, owned};
pub(crate) use file_launch::FileLog;
pub use file_launch::finish_case_group;

use crate::{folder::Folder, machine};
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_exec::{
    process::{
        capture::{self, ByteBudget, Failed, Stream},
        writes::Usage,
    },
    supervisor,
};
use redact::Redactor;
use scope::Slice;
use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

pub mod scope {
    /// Only Linux can create a cgroup slice. Portable workloads already have an outer owner.
    pub enum Slice {}
}

pub const GRACE: Duration = Duration::from_secs(10);

pub struct Launcher {
    root: PathBuf,
    wrap: Vec<String>,
    env: BTreeMap<String, String>,
    isolated_environment: bool,
    log: Arc<Mutex<fastgate_store::logs::TextLog>>,
    log_path: PathBuf,
    file_markers: Option<PathBuf>,
    redactor: Redactor,
    grace: Duration,
    starts: AtomicU32,
    log_failed: AtomicBool,
    work_check: Option<machine::WorkCheck>,
    state: Mutex<State>,
}

struct State {
    retire: Retire,
    peak: Option<u64>,
    faults: Vec<Diagnostic>,
}

#[derive(Debug)]
pub struct Finished {
    pub peak_bytes: Option<u64>,
    pub retire: Retire,
    pub faults: Vec<Diagnostic>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ended {
    pub exit: Option<i32>,
    pub signal: Option<i32>,
    pub killed: bool,
    pub wall: Duration,
}

/// How one bounded child ended, and its output.
pub struct Captured {
    pub end: Ended,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Launcher {
    pub fn new(
        root: &Path,
        wrap: &[String],
        env: &BTreeMap<String, String>,
        folder: &Folder,
        name: &str,
        slice: Option<Slice>,
        share: &dyn crate::machine::Share,
    ) -> fastgate_diag::Result<Self> {
        Ok(FileLog::create(folder, name, share)?.launch(root, wrap, env, folder, slice))
    }

    fn with_shared_log(
        root: &Path,
        wrap: &[String],
        env: &BTreeMap<String, String>,
        log_path: PathBuf,
        log: Arc<Mutex<fastgate_store::logs::TextLog>>,
        _slice: Option<Slice>,
        redactor: Redactor,
    ) -> Self {
        Self {
            root: root.to_owned(),
            wrap: wrap.to_vec(),
            env: env.clone(),
            isolated_environment: false,
            log,
            log_path,
            file_markers: None,
            redactor,
            grace: GRACE,
            starts: AtomicU32::new(0),
            log_failed: AtomicBool::new(false),
            work_check: None,
            state: Mutex::new(State {
                retire: Retire::Clean,
                peak: None,
                faults: Vec::new(),
            }),
        }
    }

    pub fn with_redactor(mut self, redactor: Redactor) -> Self {
        self.redactor = redactor;
        self
    }

    /// A portable launch starts its command with no shell guard, so every variable reaches it
    /// under its own name.
    pub fn with_unexported_env(self, _prefixes: Vec<&'static str>) -> Self {
        self
    }

    pub(crate) fn with_isolated_environment(mut self, isolated: bool) -> Self {
        self.isolated_environment = isolated;
        self
    }

    pub fn with_work_check(mut self, check: Option<machine::WorkCheck>) -> Self {
        self.work_check = check;
        self
    }

    fn child_env(&self, extra: &[(String, String)]) -> Vec<(String, String)> {
        self.env
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .chain(extra.iter().cloned())
            .collect()
    }

    pub fn log_path(&self) -> &Path {
        &self.log_path
    }

    pub fn note(&self, line: &str) {
        let write = writeln!(lock(&self.log), "{}", self.redact(line));
        if let Err(why) = write
            && !self.log_failed.swap(true, Ordering::Relaxed)
        {
            self.fault(Diagnostic::error(
                &code::CANNOT_START,
                format!(
                    "the log {} could not be written: {why}",
                    self.log_path.display()
                ),
            ));
        }
    }

    pub fn fault(&self, fault: Diagnostic) {
        lock(&self.state).faults.push(fault);
    }

    pub fn redact(&self, text: &str) -> String {
        self.redactor.apply(text)
    }

    pub fn run(
        &self,
        argv: &[String],
        extra: &[(String, String)],
        cap: Option<Duration>,
        on_line: &mut dyn FnMut(&str) -> bool,
    ) -> fastgate_diag::Result<Ended> {
        self.run_observed(argv, extra, cap, on_line, &mut |_| {})
    }

    pub fn run_observed(
        &self,
        argv: &[String],
        extra: &[(String, String)],
        cap: Option<Duration>,
        on_line: &mut dyn FnMut(&str) -> bool,
        on_err: &mut dyn FnMut(&str),
    ) -> fastgate_diag::Result<Ended> {
        self.lines(
            argv,
            extra,
            cap,
            &mut |line| on_line(line.trim_end_matches(['\n', '\r'])),
            &mut |line| on_err(line.trim_end_matches(['\n', '\r'])),
        )
    }

    pub fn run_capturing(
        &self,
        argv: &[String],
        cap: Option<Duration>,
        out: &mut dyn FnMut(&str),
        err: &mut dyn FnMut(&str),
    ) -> fastgate_diag::Result<Ended> {
        self.lines(
            argv,
            &[],
            cap,
            &mut |line| {
                out(line);
                true
            },
            err,
        )
    }

    fn lines(
        &self,
        argv: &[String],
        extra: &[(String, String)],
        cap: Option<Duration>,
        out: &mut dyn FnMut(&str) -> bool,
        err: &mut dyn FnMut(&str),
    ) -> fastgate_diag::Result<Ended> {
        let (mut command, deadline) = self.command(argv, extra, cap)?;
        let end = capture::stream(
            &mut command,
            deadline,
            self.grace,
            self.work_check(),
            &mut |stream, line| {
                let text = line.trim_end_matches(['\n', '\r']);
                match stream {
                    Stream::Out if out(line) => self.note(text),
                    Stream::Err => {
                        self.note(text);
                        err(line);
                    }
                    Stream::Out => {}
                }
            },
        )
        .map_err(|why| self.capture_fault(why))?;
        Ok(self.record(end))
    }

    pub fn run_bounded(
        &self,
        argv: &[String],
        extra: &[(String, String)],
        cap: Duration,
        bytes: usize,
    ) -> fastgate_diag::Result<Captured> {
        self.capture(argv, extra, Some(cap), bytes)
    }

    fn capture(
        &self,
        argv: &[String],
        extra: &[(String, String)],
        cap: Option<Duration>,
        bytes: usize,
    ) -> fastgate_diag::Result<Captured> {
        let (mut command, deadline) = self.command(argv, extra, cap)?;
        let output = capture::collect_checked(
            &mut command,
            Vec::new(),
            deadline,
            self.grace,
            ByteBudget::new(bytes),
            self.work_check(),
        )
        .map_err(|why| self.capture_fault(why))?;
        Ok(Captured {
            end: self.record(output.finished),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }

    fn work_check(&self) -> Option<capture::WorkCheck<'_>> {
        self.work_check
            .as_ref()
            .map(|check| check.as_ref() as capture::WorkCheck<'_>)
    }

    fn command(
        &self,
        argv: &[String],
        extra: &[(String, String)],
        cap: Option<Duration>,
    ) -> fastgate_diag::Result<(std::process::Command, Instant)> {
        let fault = |why: &str| self.capture_fault(Failed::Start(why.into()));
        let program = argv
            .first()
            .ok_or_else(|| fault("the producer has no executable"))?;
        let mut words = self.wrap.iter().chain(argv);
        let executable = words.next().expect("one executable");
        let args: Vec<_> = words.map(OsString::from).collect();
        let command = if self.isolated_environment {
            let search = self
                .env
                .get("PATH")
                .ok_or_else(|| fault("PATH is not set"))?;
            supervisor::command_with_path(executable, &args, &self.root, OsStr::new(search))
        } else {
            supervisor::command(OsStr::new(executable), &args)
        };
        let mut command = command.map_err(|why| fault(&why.to_string()))?;
        if self.isolated_environment {
            command.env_clear();
        }
        command.current_dir(&self.root).envs(self.child_env(extra));
        let deadline = Instant::now()
            .checked_add(cap.unwrap_or(fastgate_workspace::config::DEFAULT_TIMEOUT))
            .ok_or_else(|| fault("the producer deadline overflowed"))?;
        self.note(&format!("$ {program}"));
        Ok((command, deadline))
    }

    fn capture_fault(&self, why: Failed) -> Box<Diagnostic> {
        match why {
            Failed::Refused(detail) => detail,
            Failed::Start(why) => Diagnostic::error(&code::CANNOT_START, self.redact(&why)).into(),
            Failed::Incomplete(why) => {
                Diagnostic::error(&code::INTERRUPTED, self.redact(&why)).into()
            }
            Failed::Timeout(_) => {
                Diagnostic::error(&code::INTERRUPTED, "the producer exceeded its deadline").into()
            }
        }
    }

    fn record(&self, finished: capture::Finished) -> Ended {
        let mut state = lock(&self.state);
        state.peak = state.peak.max(finished.usage.peak_bytes);
        if finished.leaked {
            state.retire = Retire::Killed;
        }
        drop(state);
        let end = Ended {
            exit: finished.status.code(),
            signal: status_signal(finished.status),
            killed: finished.timed_out,
            wall: finished.wall,
        };
        self.note(&format!(
            "exit {:?} after {:.1}s",
            end.exit,
            end.wall.as_secs_f64()
        ));
        end
    }

    pub fn freeze(&self) -> fastgate_diag::Result<Retire> {
        let retire = self.retirement();
        if retire == Retire::Unknown {
            return Err(Diagnostic::error(
                &code::INTERRUPTED,
                "a portable producer did not prove tree retirement",
            )
            .into());
        }
        if retire == Retire::Killed {
            self.fault(Diagnostic::error(
                &code::INTERRUPTED,
                "a portable producer left processes behind",
            ));
        }
        Ok(retire)
    }

    pub fn finish(&self) -> Finished {
        let mut state = lock(&self.state);
        Finished {
            peak_bytes: state.peak,
            retire: if owned::launches_blocked() {
                Retire::Unknown
            } else {
                state.retire
            },
            faults: std::mem::take(&mut state.faults),
        }
    }

    pub fn writes(&self) -> Result<Usage, &'static str> {
        Err("the platform does not expose a target block write counter")
    }

    fn retirement(&self) -> Retire {
        if owned::launches_blocked() {
            Retire::Unknown
        } else {
            lock(&self.state).retire
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(unix)]
fn status_signal(status: std::process::ExitStatus) -> Option<i32> {
    use std::os::unix::process::ExitStatusExt;
    status.signal()
}

#[cfg(windows)]
fn status_signal(_status: std::process::ExitStatus) -> Option<i32> {
    None
}
