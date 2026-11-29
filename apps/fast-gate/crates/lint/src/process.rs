//! Run every tool phase with limited CPUs, bounded output and supervision of its whole group.

mod affinity;
mod group;

use crate::parse::Output;
use group::Group;
use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
use std::io::{self, Read};
use std::os::fd::AsFd;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStderr, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

pub(crate) use affinity::set_lane;
pub use group::stop_all;

const MAX_OUTPUT: usize = 64 * 1024 * 1024;
const GRACE: Duration = Duration::from_secs(2);

#[derive(Debug)]
pub enum Failed {
    Start(String),
    Timeout(Duration),
    Incomplete(String),
}

/// A child, its waitable group leader, and the two bounded streams.
struct Running {
    group: Group,
    child: Child,
    stdout: Pipe<ChildStdout>,
    stderr: Pipe<ChildStderr>,
}

pub fn run(
    argv: &[String],
    env: &[(String, String)],
    cwd: &Path,
    cores: usize,
    limit: Duration,
) -> Result<Output, Failed> {
    supervised(limit, MAX_OUTPUT, || spawn(argv, env, cwd, cores))
}

/// Captures a prepared command with the same limits and group cleanup as a lint tool.
pub fn run_command(command: &mut Command, limit: Duration) -> Result<Output, Failed> {
    run_command_limited(command.stdin(Stdio::null()), limit, MAX_OUTPUT)
}

/// Captures a prepared command with a smaller per-stream byte budget and caller-supplied stdin.
pub fn run_command_limited(
    command: &mut Command,
    limit: Duration,
    max_output: usize,
) -> Result<Output, Failed> {
    supervised(limit, max_output.min(MAX_OUTPUT), || {
        prepare(command).spawn().map_err(start_failed)
    })
}

fn supervised(
    limit: Duration,
    max_output: usize,
    spawn: impl FnOnce() -> Result<Child, Failed>,
) -> Result<Output, Failed> {
    let deadline = Instant::now().checked_add(limit).ok_or_else(|| {
        Failed::Start("the tool's time limit exceeds the monotonic clock range".into())
    })?;
    let mut running = Running::start(group::before_launch(spawn)?)?;
    let captured = running.capture(deadline, limit, max_output);
    let code = running.finish(captured.is_err())?;
    captured.map(|out| Output { code, ..out })
}

impl Running {
    fn start(mut child: Child) -> Result<Self, Failed> {
        let group = Group::new(&child);
        let stdout = Pipe::new(child.stdout.take());
        let stderr = Pipe::new(child.stderr.take());
        match (stdout, stderr) {
            (Ok(stdout), Ok(stderr)) => Ok(Self {
                group,
                child,
                stdout,
                stderr,
            }),
            (Err(e), _) | (_, Err(e)) => {
                group::finish(group, child, true).map_err(incomplete)?;
                Err(incomplete(e))
            }
        }
    }

    fn capture(
        &mut self,
        deadline: Instant,
        limit: Duration,
        max_output: usize,
    ) -> Result<Output, Failed> {
        let mut exited = None;
        loop {
            let read = self.stdout.drain(max_output).map_err(incomplete)?
                | self.stderr.drain(max_output).map_err(incomplete)?;
            if exited.is_none() && self.group.leader_exited().map_err(incomplete)? {
                exited = Some(Instant::now());
            }
            if let Some(at) = exited {
                if self.stdout.closed()
                    && self.stderr.closed()
                    && !self.group.active().map_err(incomplete)?
                {
                    if Instant::now() >= deadline {
                        return Err(Failed::Timeout(limit));
                    }
                    return Ok(Output {
                        code: None, // Read when reaping the leader.
                        stdout: self.stdout.text()?,
                        stderr: self.stderr.text()?,
                    });
                }
                if Instant::now() >= deadline.min(at + GRACE) {
                    return Err(Failed::Incomplete(
                        "a process or its output survived the launcher".into(),
                    ));
                }
            } else if Instant::now() >= deadline {
                return Err(Failed::Timeout(limit));
            }
            if !read {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    fn finish(self, stopped: bool) -> Result<Option<i32>, Failed> {
        let Self { group, child, .. } = self;
        group::finish(group, child, stopped).map_err(incomplete)
    }
}

fn spawn(
    argv: &[String],
    env: &[(String, String)],
    cwd: &Path,
    cores: usize,
) -> Result<Child, Failed> {
    let (program, args) = argv
        .split_first()
        .ok_or_else(|| Failed::Start("the launcher is empty".into()))?;
    let mut command = Command::new(program);
    command
        .args(args)
        .envs(env.iter().map(|(k, v)| (k, v)))
        .current_dir(cwd)
        .env_remove("RUFF_OUTPUT_FILE")
        .env("NO_COLOR", "1")
        .env("FORCE_COLOR", "0");
    affinity::spawn(prepare(command.stdin(Stdio::null())), cores.max(1)).map_err(start_failed)
}

fn prepare(command: &mut Command) -> &mut Command {
    command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
}

fn start_failed(error: io::Error) -> Failed {
    Failed::Start(format!("could not start the launcher: {error}"))
}

fn incomplete(error: io::Error) -> Failed {
    Failed::Incomplete(error.to_string())
}

struct Pipe<T> {
    reader: Option<T>,
    bytes: Vec<u8>,
}

impl<T: AsFd + Read> Pipe<T> {
    fn new(reader: Option<T>) -> io::Result<Self> {
        let pipe = reader.ok_or_else(|| io::Error::other("a tool output pipe was not created"))?;
        let flags = fcntl_getfl(&pipe)?;
        fcntl_setfl(&pipe, flags | OFlags::NONBLOCK)?;
        Ok(Self {
            reader: Some(pipe),
            bytes: Vec::new(),
        })
    }

    fn drain(&mut self, max_output: usize) -> io::Result<bool> {
        let Some(reader) = &mut self.reader else {
            return Ok(false);
        };
        let mut buf = [0; 8192];
        match reader.read(&mut buf) {
            Ok(0) => self.reader = None,
            Ok(n) if self.bytes.len() + n <= max_output => {
                self.bytes.extend_from_slice(&buf[..n]);
                return Ok(true);
            }
            Ok(_) => return Err(io::Error::other("tool output exceeded its byte limit")),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) => {}
            Err(e) => return Err(e),
        }
        Ok(false)
    }

    fn closed(&self) -> bool {
        self.reader.is_none()
    }

    fn text(&mut self) -> Result<String, Failed> {
        String::from_utf8(std::mem::take(&mut self.bytes))
            .map_err(|_| Failed::Incomplete("tool output was not UTF-8".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(script: &str, limit: Duration) -> Result<Output, Failed> {
        let argv = ["sh", "-c", script].map(str::to_owned);
        run(&argv, &[], Path::new("."), 1, limit)
    }

    #[test]
    fn both_outputs_the_code_and_the_environment_come_through() {
        let argv = ["sh", "-c", "echo out $X; echo err >&2; exit 3"].map(str::to_owned);
        let env = [("X".to_owned(), "1".to_owned())];
        let out = run(&argv, &env, Path::new("."), 1, Duration::from_secs(10)).expect("ran");
        assert_eq!(
            (out.code, out.stdout.as_str(), out.stderr.as_str()),
            (Some(3), "out 1\n", "err\n")
        );
    }

    #[test]
    fn a_missing_program_and_a_hung_one_are_failures() {
        let argv = ["fast-gate-no-such-tool".to_owned()];
        let missing = run(&argv, &[], Path::new("."), 1, Duration::from_secs(5));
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
