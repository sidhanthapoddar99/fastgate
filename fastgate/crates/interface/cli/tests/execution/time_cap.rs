//! A command that runs past its time cap.

use crate::common::{Sample, code, guard_off};

/// fastgate stops the target's whole group at the cap, and the group's memory counts go with it.
/// They are read before that, so the run knows that the time ended the command, not the memory.
#[test]
fn a_command_stopped_at_its_time_cap_is_red_and_says_so() {
    if guard_off() {
        return;
    }
    let (doc, out) = stopped_at_cap("0");
    assert_eq!(doc["machine"]["load_max"], 0.0, "{doc}");
    assert_eq!(doc["machine"]["over_full"], false, "{doc}");
    assert_eq!(code(&out), 1, "{doc}");
    assert_eq!(doc["verdict"]["state"], "red", "{doc}");
    let failures = doc["failures"].to_string();
    assert!(failures.contains("stopped at its time cap"), "{doc}");
}

#[test]
fn a_command_stopped_on_an_over_full_machine_is_unjudged() {
    if guard_off() {
        return;
    }
    let (doc, out) = stopped_at_cap("2");
    assert_eq!(doc["machine"]["load_max"], 2.0, "{doc}");
    assert_eq!(code(&out), 3, "{doc}");
    assert_eq!(doc["verdict"]["state"], "could_not_run", "{doc}");
    assert!(crate::common::assert_timeout(&doc, code(&out), "slow"));
}

fn stopped_at_cap(load: &str) -> (serde_json::Value, std::process::Output) {
    let sample = Sample::new();
    sample.write(
        "fastgate.toml",
        &crate::common::bounded(
            "[target.slow]\nrunner = \"command\"\ncommand = [\"sleep\", \"60\"]\nbudget = \"1s\"\n",
        ),
    );
    sample.json_env(&["run", "slow"], &[("FG_TEST_LOAD_PER_CPU", load)])
}

/// Drain a live writer through the same monitor the CLI uses. The writer's alarm
/// bounds the fixture independently if the monitor ever starves on output.
pub(super) fn drain_writer(cap: std::time::Duration) -> fastgate_exec::process::drain::Drained {
    use fastgate_exec::process::drain::{self, Limits};
    use fastgate_exec::producer::{Producer, reap};
    use rustix::process::{Pid, Signal, kill_process};
    use std::time::{Duration, Instant};

    let child = started_writer();
    let pid = Pid::from_raw(child.id() as i32).unwrap();
    let limits = Limits {
        cap: Some(cap),
        grace: Duration::from_secs(2),
    };
    limits.check().unwrap();
    let mut lines = 0;
    let mut result = drain::wait(
        Producer::from_child(child),
        &limits,
        Instant::now(),
        &mut |_| lines += 1,
        &mut |_| {},
        &mut || {
            kill_process(pid, Signal::KILL).expect("kill the unreaped writer");
            true
        },
    )
    .expect("monitor writer");
    reap(result.child.take().expect("observed writer exit")).expect("reap writer");
    assert!(lines > 0);
    result
}

fn started_writer() -> std::process::Child {
    use std::io::Read;
    use std::process::{Command, Stdio};

    // Start the drain clock on actual output. The CLI's startup deadline also covers
    // systemd placement, which can expire before the child gets to print a byte.
    let mut child = Command::new("/usr/bin/python3")
        .args([
            "-I",
            "-S",
            "-c",
            "import os, signal\nsignal.alarm(20)\nwhile True: os.write(1, b'x\\n')",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("writer");
    let mut line = [0; 2];
    child
        .stdout
        .as_mut()
        .unwrap()
        .read_exact(&mut line)
        .expect("writer started");
    assert_eq!(&line, b"x\n");
    child
}
