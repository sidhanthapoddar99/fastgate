//! Private outputs and owned producers are recovered after the CLI dies.

mod common;

use common::{Sample, alive, code, tidy};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[test]
fn the_next_run_sweeps_an_unguarded_producer_after_the_cli_is_killed() {
    recover("off");
}

#[test]
fn the_next_run_sweeps_a_guarded_producer_after_the_cli_is_killed() {
    if !common::guard_off() {
        recover("required");
    }
}

fn recover(guard: &str) {
    let s = Sample::new();
    let runtime = tempfile::tempdir_in("/dev/shm").expect("private tmpfs runtime");
    let address = if guard == "required" {
        let actual =
            std::path::PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").expect("runtime"));
        let bus = actual.join("bus");
        std::os::unix::fs::symlink(&bus, runtime.path().join("bus"))
            .expect("connect fixture to user bus");
        std::os::unix::fs::symlink(actual.join("systemd"), runtime.path().join("systemd"))
            .expect("connect fixture to user manager");
        format!("unix:path={}", bus.display())
    } else {
        String::new()
    };
    let fastgate = s.home.path().join("fastgate");
    let marker = s.dir.path().join("producer");
    let project = s.dir.path().join("producer.toml");
    std::fs::write(
        &project,
        format!(
            "[target.e]\nrunner = \"command\"\njunit = true\ncommand = [\"sh\", \"-c\", \
             \"echo raw-producer-output > \\\"$FASTGATE_JUNIT\\\"; printf '%s\\\\n%s\\\\n' \
             \\\"$$\\\" \\\"$FASTGATE_JUNIT\\\" > '{}'; exec sleep 60\"]\n",
            marker.display(),
        ),
    )
    .expect("write config");
    let stderr = s.dir.path().join("recovery-run.stderr");
    let mut child = Command::new(env!("CARGO_BIN_EXE_fast-gate"))
        .args(["run", "--config", project.to_str().expect("path")])
        .current_dir(s.dir.path())
        .env("XDG_RUNTIME_DIR", runtime.path())
        .env("FASTGATE_HOME", &fastgate)
        .env("DBUS_SESSION_BUS_ADDRESS", &address)
        .env("FASTGATE_GUARD", guard)
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(&stderr).expect("capture stderr"))
        .spawn()
        .expect("run");
    let started = Instant::now();
    let marker = loop {
        if let Ok(mark) = std::fs::read_to_string(&marker)
            && mark.lines().count() == 2
            && mark.ends_with('\n')
        {
            break mark;
        }
        let gone = child.try_wait().expect("status");
        if gone.is_some() || started.elapsed() >= Duration::from_secs(15) {
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "producer didn't start: {}",
                std::fs::read_to_string(&stderr).expect("stderr")
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let (pid, path) = marker
        .trim_end()
        .split_once('\n')
        .expect("producer and path");
    let pid = pid.parse().expect("producer pid");
    let raw = std::path::Path::new(path);
    let run = raw.ancestors().nth(3).expect("scratch run");
    let active = raw.exists() && !run.starts_with(runtime.path());
    child.kill().expect("SIGKILL");
    child.wait().expect("reap run");
    assert!(active, "{raw:?} did not use stable scratch");
    assert!(
        raw.is_file(),
        "the process died before it could clean its output"
    );
    let next_runtime = tempfile::tempdir_in("/dev/shm").expect("new runtime");
    if guard == "required" {
        for name in ["bus", "systemd"] {
            std::os::unix::fs::symlink(runtime.path().join(name), next_runtime.path().join(name))
                .expect("connect next runtime to user systemd");
        }
    }
    let out = s.run_env(
        &["run", "--json"],
        &[
            (
                "XDG_RUNTIME_DIR",
                next_runtime.path().to_str().expect("path"),
            ),
            ("FASTGATE_GUARD", guard),
            ("DBUS_SESSION_BUS_ADDRESS", &address),
        ],
    );
    assert_eq!(code(&out), 0, "{}", common::stdout(&out));
    let gone = Instant::now();
    while alive(pid) && gone.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(10));
    }
    let still_alive = alive(pid);
    if still_alive {
        tidy(pid);
    }
    assert!(!still_alive, "the first producer survived the sweep");
    assert!(!run.exists(), "the next run left {run:?} behind");
}
