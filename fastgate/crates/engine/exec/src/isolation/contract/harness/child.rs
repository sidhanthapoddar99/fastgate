//! One contract test run in a fresh process of this test binary.

use super::{SUBJECT_ENV, Subject};
use crate::isolation::group;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

/// How long one backend's run of one test may take.
const CHILD_DEADLINE: Duration = Duration::from_secs(120);

/// Runs this binary's test `test` against `subject` in a child, with `env` added, and says why
/// it failed.
pub(in super::super) fn run_child(
    test: &str,
    subject: Subject,
    env: &[(&str, &Path)],
) -> Result<(), String> {
    let mut command = Command::new(std::env::current_exe().expect("test binary"));
    command
        .args(["--exact", test, "--nocapture", "--test-threads", "1"])
        .env(SUBJECT_ENV, subject.name())
        .env_remove(crate::isolation::fake::SELECT_ENV);
    for (name, value) in env {
        command.env(name, value);
    }
    // A follower joins a group a sleeping process leads, so it does not lead its own.
    let leader = match subject {
        Subject::GroupFollower => {
            let mut sleeper = Command::new("/bin/sleep");
            sleeper.arg("600");
            std::os::unix::process::CommandExt::process_group(&mut sleeper, 0);
            let sleeper = fastgate_base::reaper::spawn(&mut sleeper)
                .map_err(|e| format!("the group's leader could not start: {e}"))?;
            let pgid = i32::try_from(sleeper.id()).expect("a process ID");
            std::os::unix::process::CommandExt::process_group(&mut command, pgid);
            Some(sleeper)
        }
        _ => {
            std::os::unix::process::CommandExt::process_group(&mut command, 0);
            None
        }
    };
    let output = group::tree::with_parallel_children(|| output_within(command));
    if let Some(mut leader) = leader {
        let _ = leader.kill();
        let _ = leader.wait();
    }
    let output = output
        .map_err(|why| format!("the child could not run: {why}"))?
        .map_err(|why| format!("the child could not run: {why}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    if output.status.success() && stdout.contains("1 passed") {
        return Ok(());
    }
    Err(format!(
        "{}\n{stdout}{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    ))
}

/// The child's output, or its kill once it ran past the deadline. The child is registered as this
/// process's own, so a reaper running here never takes its exit status, and its output goes to
/// unnamed files, which nothing can leave behind.
fn output_within(mut command: Command) -> std::io::Result<std::process::Output> {
    use std::io::{Read, Seek};
    let mut out = tempfile::tempfile()?;
    let mut err = tempfile::tempfile()?;
    command.stdout(out.try_clone()?).stderr(err.try_clone()?);
    let mut child = fastgate_base::reaper::spawn(&mut command)?;
    let deadline = Instant::now() + CHILD_DEADLINE;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            break child.wait()?;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let read = |file: &mut std::fs::File| -> std::io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        file.rewind()?;
        file.read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    Ok(std::process::Output {
        status,
        stdout: read(&mut out)?,
        stderr: read(&mut err)?,
    })
}
