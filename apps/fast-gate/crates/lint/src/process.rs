//! Runs one tool process: from a folder, with nothing on stdin, both outputs read in full, and the
//! whole of it, the process and its output, under one time limit and one size limit, so a hung
//! tool, a helper that keeps a pipe open, or a flood of output cannot hold the gate or its memory.
//! These tools build nothing, so they run as plain children; Cargo's tools run under fast-gate's
//! memory guard.
//!
//! Each tool leads a process group of its own, so a stop reaches every process it started. The
//! groups still running are listed, so a caller that is being stopped can stop them too with
//! [`stop_all`].

use crate::parse::Output;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

/// The most either output may hold. A report this long is not one a tool writes for a unit.
const MAX_OUTPUT: usize = 64 * 1024 * 1024;

/// How long the outputs may stay open after the tool itself exited, held by a process it started.
const GRACE: Duration = Duration::from_secs(2);

/// The process groups of the tools running now.
static LIVE: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// Why a process gave no output to judge.
#[derive(Debug)]
pub enum Failed {
    /// The program could not start, such as when it is not installed.
    Start(String),
    /// It ran past its limit and was stopped.
    Timeout(Duration),
    /// Its output was not all read: too long, a read failed, or a process it started kept a pipe
    /// open after it exited.
    Incomplete(String),
}

type Captured = Result<Vec<u8>, String>;

/// Runs `argv` in `cwd` with `env` added, and returns what it printed and how it exited.
pub fn run(
    argv: &[String],
    env: &[(String, String)],
    cwd: &Path,
    limit: Duration,
) -> Result<Output, Failed> {
    let deadline = Instant::now() + limit;
    let mut child = spawn(argv, env, cwd)?;
    let group = Group::new(child.id());
    let stdout = drain(child.stdout.take(), child.id());
    let stderr = drain(child.stderr.take(), child.id());
    let code = match wait(&mut child, deadline) {
        Ok(code) => code,
        Err(()) => {
            group.kill();
            let _ = child.kill();
            let _ = child.wait();
            return Err(Failed::Timeout(limit));
        }
    };
    let until = deadline.min(Instant::now() + GRACE);
    let (stdout, stderr) = match (collect(&stdout, until), collect(&stderr, until)) {
        (Some(o), Some(e)) => (o, e),
        _ => {
            group.kill();
            let why = "a process it started kept its output open after it exited";
            return Err(Failed::Incomplete(why.to_owned()));
        }
    };
    Ok(Output {
        code,
        stdout: text(stdout)?,
        stderr: text(stderr)?,
    })
}

fn spawn(argv: &[String], env: &[(String, String)], cwd: &Path) -> Result<Child, Failed> {
    let (program, args) = argv
        .split_first()
        .ok_or_else(|| Failed::Start("the launcher is empty".to_owned()))?;
    Command::new(program)
        .args(args)
        .envs(env.iter().map(|(k, v)| (k, v)))
        .current_dir(cwd)
        // Plain text, so a report holds no colour codes.
        .env("NO_COLOR", "1")
        .env("FORCE_COLOR", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|e| {
            Failed::Start(format!(
                "`{program}` could not start in {}: {e}",
                cwd.display()
            ))
        })
}

/// Reads a pipe to its end on its own thread, so a full pipe never blocks the child. Past the size
/// limit, or on a failed read, it stops the tool's group, because the rest of the report is lost.
fn drain(pipe: Option<impl Read + Send + 'static>, group: u32) -> Receiver<Captured> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let got = match pipe {
            Some(p) => read_bounded(p),
            None => Ok(Vec::new()),
        };
        if got.is_err() {
            kill_group(group);
        }
        let _ = tx.send(got);
    });
    rx
}

fn read_bounded(pipe: impl Read) -> Captured {
    let mut buf = Vec::new();
    pipe.take(MAX_OUTPUT as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("its output could not be read: {e}"))?;
    if buf.len() > MAX_OUTPUT {
        return Err(format!(
            "it printed more than {} MiB",
            MAX_OUTPUT / 1024 / 1024
        ));
    }
    Ok(buf)
}

/// One output, or `None` when it is still open at `until`.
fn collect(rx: &Receiver<Captured>, until: Instant) -> Option<Captured> {
    rx.recv_timeout(until.saturating_duration_since(Instant::now()))
        .ok()
}

fn text(c: Captured) -> Result<String, Failed> {
    c.map(|b| String::from_utf8_lossy(&b).into_owned())
        .map_err(Failed::Incomplete)
}

/// The child's exit code, or `Err` once `deadline` passes with the child still running.
fn wait(child: &mut Child, deadline: Instant) -> Result<Option<i32>, ()> {
    let mut pause = Duration::from_millis(1);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status.code()),
            Ok(None) if Instant::now() >= deadline => return Err(()),
            Ok(None) => {
                std::thread::sleep(pause);
                pause = (pause * 2).min(Duration::from_millis(20));
            }
            Err(_) => return Err(()),
        }
    }
}

/// A running tool's process group, listed in [`LIVE`] while it runs.
struct Group(u32);

impl Group {
    fn new(pid: u32) -> Self {
        LIVE.lock().unwrap_or_else(|p| p.into_inner()).push(pid);
        Self(pid)
    }

    fn kill(&self) {
        kill_group(self.0);
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        LIVE.lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|g| *g != self.0);
    }
}

/// Stops every tool still running, and every process each started, for a caller that is itself
/// being stopped.
pub fn stop_all() {
    for pid in LIVE.lock().unwrap_or_else(|p| p.into_inner()).iter() {
        kill_group(*pid);
    }
}

/// Kills every process in the group `pid` leads. `kill` is run as a program, because the
/// workspace forbids `unsafe` and the system call needs it.
fn kill_group(pid: u32) {
    let _ = Command::new("kill")
        .args(["-KILL", "--", &format!("-{pid}")])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(script: &str, limit: Duration) -> Result<Output, Failed> {
        let argv = ["sh", "-c", script].map(str::to_owned);
        run(&argv, &[], Path::new("."), limit)
    }

    #[test]
    fn both_outputs_the_code_and_the_environment_come_through() {
        let argv = ["sh", "-c", "echo out $X; echo err >&2; exit 3"].map(str::to_owned);
        let env = [("X".to_owned(), "1".to_owned())];
        let out = run(&argv, &env, Path::new("."), Duration::from_secs(10)).expect("ran");
        assert_eq!(
            (out.code, out.stdout.as_str(), out.stderr.as_str()),
            (Some(3), "out 1\n", "err\n")
        );
    }

    #[test]
    fn a_missing_program_and_a_hung_one_are_failures() {
        let argv = ["fast-gate-no-such-tool".to_owned()];
        let missing = run(&argv, &[], Path::new("."), Duration::from_secs(5));
        assert!(matches!(missing, Err(Failed::Start(_))));
        let start = Instant::now();
        // The grandchild holds the pipes open; the stop must reach it too.
        let hung = sh("sleep 30 & sleep 30", Duration::from_millis(100));
        assert!(matches!(hung, Err(Failed::Timeout(_))));
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_launcher_that_exits_while_its_child_holds_the_pipe_does_not_hang() {
        let start = Instant::now();
        let r = sh("sleep 30 & exit 0", Duration::from_secs(60));
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{:?}",
            start.elapsed()
        );
        assert!(
            matches!(r, Err(Failed::Incomplete(_))),
            "output still held open is no report"
        );
    }

    #[test]
    fn output_past_the_budget_is_not_a_report() {
        let r = sh("head -c 80000000 /dev/zero", Duration::from_secs(60));
        assert!(matches!(r, Err(Failed::Incomplete(_))));
    }
}
