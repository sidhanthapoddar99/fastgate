//! Runs one tool process: from a folder, with nothing on stdin, both outputs read in full, and
//! stopped at a time limit so a hung tool cannot hold the gate. These tools build nothing, so they
//! run as plain children; Cargo's tools run under fast-gate's memory guard.

use crate::parse::Output;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// Why a process gave no output to judge.
#[derive(Debug)]
pub enum Failed {
    /// The program could not start, such as when it is not installed.
    Start(String),
    /// It ran past its limit and was stopped.
    Timeout(Duration),
}

/// Runs `argv` in `cwd` and returns what it printed and how it exited.
pub fn run(argv: &[String], cwd: &Path, limit: Duration) -> Result<Output, Failed> {
    let (program, args) = argv
        .split_first()
        .ok_or_else(|| Failed::Start("the launcher is empty".to_owned()))?;
    let mut child = Command::new(program)
        .args(args)
        .current_dir(cwd)
        // Plain text, so a report holds no colour codes.
        .env("NO_COLOR", "1")
        .env("FORCE_COLOR", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Its own process group, so a stop at the time limit reaches every process the launcher
        // started, and none keeps the pipes open.
        .process_group(0)
        .spawn()
        .map_err(|e| {
            Failed::Start(format!(
                "`{program}` could not start in {}: {e}",
                cwd.display()
            ))
        })?;
    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());
    let code = wait(&mut child, limit)?;
    Ok(Output {
        code,
        stdout: joined(stdout),
        stderr: joined(stderr),
    })
}

type Reader = std::thread::JoinHandle<Vec<u8>>;

/// Reads a pipe to its end on its own thread, so a full pipe never blocks the child.
fn drain(pipe: Option<impl Read + Send + 'static>) -> Option<Reader> {
    pipe.map(|mut p| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = p.read_to_end(&mut buf);
            buf
        })
    })
}

fn joined(reader: Option<Reader>) -> String {
    let bytes = reader.and_then(|r| r.join().ok()).unwrap_or_default();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The child's exit code, waiting at most `limit`; past it the child is killed.
fn wait(child: &mut Child, limit: Duration) -> Result<Option<i32>, Failed> {
    let start = Instant::now();
    let mut pause = Duration::from_millis(1);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status.code()),
            Ok(None) if start.elapsed() >= limit => {
                kill_group(child.id());
                let _ = child.kill();
                let _ = child.wait();
                return Err(Failed::Timeout(limit));
            }
            Ok(None) => {
                std::thread::sleep(pause);
                pause = (pause * 2).min(Duration::from_millis(20));
            }
            Err(e) => {
                return Err(Failed::Start(format!(
                    "the tool could not be waited on: {e}"
                )));
            }
        }
    }
}

/// Kills every process in the group the child leads. `kill` is run as a program, because the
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

    fn argv(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| (*w).to_owned()).collect()
    }

    #[test]
    fn both_outputs_and_the_code_come_back() {
        let out = run(
            &argv(&["sh", "-c", "echo out; echo err >&2; exit 3"]),
            Path::new("."),
            Duration::from_secs(10),
        )
        .expect("ran");
        assert_eq!(
            (out.code, out.stdout.as_str(), out.stderr.as_str()),
            (Some(3), "out\n", "err\n")
        );
    }

    #[test]
    fn a_missing_program_and_a_hung_one_are_failures() {
        let missing = run(
            &argv(&["fast-gate-no-such-tool"]),
            Path::new("."),
            Duration::from_secs(5),
        );
        assert!(matches!(missing, Err(Failed::Start(_))));
        let start = Instant::now();
        // The grandchild holds the pipes open; the stop must reach it too.
        let hung = run(
            &argv(&["sh", "-c", "sleep 30 & sleep 30"]),
            Path::new("."),
            Duration::from_millis(100),
        );
        assert!(matches!(hung, Err(Failed::Timeout(_))));
        assert!(start.elapsed() < Duration::from_secs(10));
    }
}
