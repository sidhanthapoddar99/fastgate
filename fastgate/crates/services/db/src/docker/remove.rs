//! Removing one of the broker's containers, and proving that it is gone.

use super::{docker, failed, inspect};
use fastgate_diag::{Diagnostic, codes::db as code};
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::time::Duration;

/// Remove the container `id`, only when its labels name this home and `identity`, and prove it is
/// gone. A container that is already gone is not an error.
pub(crate) fn remove(id: &str, home_label: &str, identity: &str) -> fastgate_diag::Result<()> {
    let Some(found) = inspect(id)? else {
        return Ok(());
    };
    if found.home.as_deref() != Some(home_label) || found.identity.as_deref() != Some(identity) {
        return Err(Diagnostic::error(
            &code::DOCKER_FAILED,
            format!(
                "refused to remove container {id}: its labels do not name this home and server {identity}"
            ),
        ).boxed());
    }
    remove_owned(id)
}

#[cfg(feature = "test-fixtures")]
pub(crate) fn remove_fixture(id: &str, token: &str) -> fastgate_diag::Result<()> {
    let Some(found) = inspect(id)? else {
        return Ok(());
    };
    if found.fixture.as_deref() != Some(token) {
        return Err(Diagnostic::error(
            &code::DOCKER_FAILED,
            format!("refused to remove container {id}: its fixture label does not match"),
        )
        .boxed());
    }
    remove_owned(id)
}

fn remove_owned(id: &str) -> fastgate_diag::Result<()> {
    let out = docker(&["rm", "-f", "-v", id])?;
    let Some(left) = inspect(id)? else {
        return Ok(());
    };
    if left.removing {
        wait_removed(id);
        if inspect(id)?.is_none() {
            return Ok(());
        }
    }
    Err(failed(&format!("remove {id}"), &out))
}

/// Whether the broker's container `id` ended and is gone. The broker's containers carry `--rm`, so
/// Docker removes one that has stopped a moment later, and this waits for that. `false` for one
/// that runs, that never started, or that Docker still has after the wait.
pub(crate) fn ended(id: &str) -> fastgate_diag::Result<bool> {
    let Some(left) = inspect(id)? else {
        return Ok(true);
    };
    if left.running || left.never_started {
        return Ok(false);
    }
    wait_removed(id);
    Ok(inspect(id)?.is_none())
}

/// The longest a removal that Docker already began may take.
const REMOVAL_TIME: Duration = Duration::from_secs(30);

/// Waits for Docker's word that the container `id` is gone, for at most [`REMOVAL_TIME`]. Docker
/// repeats the events it still knows first, so a removal that ended before this call counts. They
/// are asked for from the start of time, because a remote engine can have another clock.
fn wait_removed(id: &str) {
    let mut command = Command::new("docker");
    let container = format!("container={id}");
    command.args(["events", "--since", "1", "--filter", &container]);
    command.args(["--filter", "event=destroy"]);
    wait_for_line(command, REMOVAL_TIME);
}

/// Runs `command` until it writes a line, ends or has run for `time`, then stops it.
fn wait_for_line(mut command: Command, time: Duration) {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let Ok(mut child) = fastgate_base::launch::spawn(&mut command) else {
        return;
    };
    let (sent, line) = std::sync::mpsc::channel();
    if let Some(stdout) = child.stdout.take() {
        std::thread::spawn(move || {
            let _ = BufReader::new(stdout).read_line(&mut String::new());
            let _ = sent.send(());
        });
        let _ = line.recv_timeout(time);
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::super::{HOME_LABEL, IDENTITY_LABEL, stdout};
    use super::*;

    /// The broker's containers carry `--rm`, so Docker removes one itself as soon as its server
    /// ends. For a moment it still lists the container and refuses a second removal.
    #[test]
    fn a_container_that_docker_is_already_removing_is_waited_for() {
        let fixture = crate::test_fixture::Fixture::new().expect("fixture");
        let labels = [
            format!("{HOME_LABEL}=ending"),
            format!("{IDENTITY_LABEL}=ending"),
            fixture.label(),
        ];
        let ids: Vec<String> = (0..6)
            .map(|_| {
                let mut args = vec!["run", "-d", "--rm", "--memory", "64m"];
                for label in &labels {
                    args.extend(["--label", label]);
                }
                args.extend(["postgres:19.0-alpine", "sleep", "300"]);
                stdout(&docker(&args).unwrap())
            })
            .collect();
        let removed: Vec<_> = std::thread::scope(|scope| {
            let ending: Vec<_> = ids
                .iter()
                .map(|id| {
                    scope.spawn(move || {
                        assert!(docker(&["kill", id]).unwrap().status.success());
                        remove(id, "ending", "ending")
                    })
                })
                .collect();
            ending.into_iter().map(|t| t.join().unwrap()).collect()
        });
        for result in removed {
            result.unwrap();
        }
        for id in &ids {
            assert!(inspect(id).unwrap().is_none());
        }
    }

    #[test]
    fn a_wait_for_a_line_ends_at_the_line_and_at_its_time() {
        let started = std::time::Instant::now();
        let sh = |script: &str| {
            let mut command = Command::new("sh");
            command.args(["-c", script]);
            command
        };
        wait_for_line(sh("echo gone; exec sleep 30"), Duration::from_secs(20));
        wait_for_line(sh("exec sleep 30"), Duration::from_millis(200));
        assert!(started.elapsed() < Duration::from_secs(10));
    }
}
