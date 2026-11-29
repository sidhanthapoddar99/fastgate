//! Starting a target's children: under its `wrap` prefix, with its variables, from the project root,
//! in the target's cgroup slice, with every line of output in the target's log with secrets hidden.
//! A child that runs past its cap has its whole process tree killed.

pub mod redact;
pub mod scope;

use fast_gate_diag::{Diagnostic, codes::run as code};
use redact::Redactor;
use scope::{SLICE_ENV, Slice};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Starts one target's children.
pub struct Launcher {
    root: PathBuf,
    wrap: Vec<String>,
    env: BTreeMap<String, String>,
    log: Arc<Mutex<File>>,
    log_path: PathBuf,
    redactor: Redactor,
    slice: Mutex<Option<Slice>>,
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
        })
    }

    pub fn log_path(&self) -> &Path {
        &self.log_path
    }

    /// Writes one line to the log, with secrets hidden.
    pub fn note(&self, line: &str) {
        if let Ok(mut f) = self.log.lock() {
            let _ = writeln!(f, "{}", self.redactor.apply(line));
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
        let full = self.command_line(argv);
        self.note(&format!("$ {}", full.join(" ")));
        let started = Instant::now();
        let mut child = self.spawn(&full, extra_env)?;
        let stderr = child.stderr.take().map(|err| self.copy_to_log(err));
        let stdout = child.stdout.take();
        let watch = cap.map(|c| self.watchdog(child.id(), c));
        if let Some(out) = stdout {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if on_line(&line) {
                    self.note(&line);
                }
            }
        }
        let status = child.wait().map_err(|e| start_error(&full[0], &e))?;
        let killed = watch.is_some_and(|w| w.finish());
        if let Some(t) = stderr {
            let _ = t.join();
        }
        self.guard_started()?;
        let ended = Ended {
            exit: status.code(),
            killed,
            wall: started.elapsed(),
        };
        self.note(&format!(
            "exit {:?} after {:.1}s",
            ended.exit,
            ended.wall.as_secs_f64()
        ));
        Ok(ended)
    }

    /// The slice's peak memory and whether the tree retired, after the target's last child. The
    /// caller stops the slice, with the run's others, through [`scope::stop_all`].
    pub fn finish(&self) -> (Option<u64>, bool) {
        let Ok(mut guard) = self.slice.lock() else {
            return (None, false);
        };
        let Some(slice) = guard.as_mut() else {
            return (None, true);
        };
        let retired = slice.wait_retired(Duration::from_secs(10));
        (slice.peak_bytes(), retired)
    }

    /// The slice's unit name, when the children run in one.
    pub fn slice_name(&self) -> Option<String> {
        self.slice
            .lock()
            .ok()
            .and_then(|s| s.as_ref().map(|s| s.name.clone()))
    }

    /// With a slice, its cgroup must exist once a child has run in it; a missing one means
    /// `systemd-run` did not start the scope, so the child ran in no guard or not at all.
    fn guard_started(&self) -> fast_gate_diag::Result<()> {
        let Ok(mut guard) = self.slice.lock() else {
            return Ok(());
        };
        let Some(slice) = guard.as_mut() else {
            return Ok(());
        };
        if slice.locate().is_some() {
            return Ok(());
        }
        let log = self.log_path().display().to_string();
        Err(crate::guard::unavailable(&format!(
            "`systemd-run --user --scope` did not start the scope of slice {}; see {log}",
            slice.name
        )))
    }

    /// Whether the children run in a measured cgroup slice.
    pub fn scoped(&self) -> bool {
        self.slice.lock().is_ok_and(|s| s.is_some())
    }

    fn command_line(&self, argv: &[String]) -> Vec<String> {
        let mut full = Vec::new();
        if let Ok(guard) = self.slice.lock()
            && let Some(slice) = guard.as_ref()
        {
            full.extend(slice.prefix());
        }
        full.extend(self.wrap.iter().cloned());
        full.extend(argv.iter().cloned());
        full
    }

    fn spawn(
        &self,
        full: &[String],
        extra_env: &[(String, String)],
    ) -> fast_gate_diag::Result<Child> {
        let mut cmd = Command::new(&full[0]);
        cmd.args(&full[1..])
            .current_dir(&self.root)
            .envs(&self.env)
            .envs(extra_env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        if let Ok(guard) = self.slice.lock()
            && let Some(slice) = guard.as_ref()
        {
            cmd.env(SLICE_ENV, &slice.name);
        }
        cmd.spawn().map_err(|e| start_error(&full[0], &e))
    }

    fn copy_to_log(&self, err: impl std::io::Read + Send + 'static) -> std::thread::JoinHandle<()> {
        let log = Arc::clone(&self.log);
        let redactor = self.redactor.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(err).lines().map_while(Result::ok) {
                if let Ok(mut f) = log.lock() {
                    let _ = writeln!(f, "{}", redactor.apply(&line));
                }
            }
        })
    }

    /// A thread that kills the child's tree once `cap` has passed: the slice when there is one,
    /// else the child's process group.
    fn watchdog(&self, pid: u32, cap: Duration) -> Watchdog {
        let done = Arc::new(Mutex::new(false));
        let fired = Arc::new(Mutex::new(false));
        let slice_name = self
            .slice
            .lock()
            .ok()
            .and_then(|s| s.as_ref().map(|s| s.name.clone()));
        let (d, f) = (Arc::clone(&done), Arc::clone(&fired));
        let handle = std::thread::spawn(move || {
            // `finish` unparks the thread, so a child that ends early costs no wait.
            let until = Instant::now() + cap;
            loop {
                if d.lock().is_ok_and(|x| *x) {
                    return;
                }
                let left = until.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                std::thread::park_timeout(left);
            }
            if let Ok(mut x) = f.lock() {
                *x = true;
            }
            kill_tree(pid, slice_name.as_deref());
        });
        Watchdog {
            done,
            fired,
            handle,
        }
    }
}

struct Watchdog {
    done: Arc<Mutex<bool>>,
    fired: Arc<Mutex<bool>>,
    handle: std::thread::JoinHandle<()>,
}

impl Watchdog {
    /// Stops the watch; whether it had fired.
    fn finish(self) -> bool {
        if let Ok(mut d) = self.done.lock() {
            *d = true;
        }
        self.handle.thread().unpark();
        let _ = self.handle.join();
        self.fired.lock().is_ok_and(|f| *f)
    }
}

/// Kills a process tree: every process in the slice, or the process group `pid` leads.
fn kill_tree(pid: u32, slice: Option<&str>) {
    if let Some(name) = slice {
        let mut s = Slice::named(name);
        if s.kill() {
            return;
        }
    }
    let _ = Command::new("kill")
        .args(["-KILL", "--", &format!("-{pid}")])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn start_error(program: &str, e: &std::io::Error) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::CANNOT_START,
        format!("`{program}` could not be started: {e}"),
    ))
}
