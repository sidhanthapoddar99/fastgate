//! How a target's work ends: work that had to be killed is never green, output that is not UTF-8
//! never cuts a child off, a signal stops every process of the run, and the guard's swap limit
//! holds for every scope in the run, a wrapper's own included.
//!
//! Each case runs with the guard on, when this machine has one, and off, because each mode finds
//! and kills a tree its own way.

mod common;

use common::{Sample, code};
use serde_json::Value;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The guard settings to try on this machine.
fn guards() -> Vec<&'static str> {
    if common::guard_off() {
        vec!["off"]
    } else {
        vec!["required", "off"]
    }
}

/// Runs one command target whose shell script is `script`, and returns its document, exit code and
/// time.
fn run(s: &Sample, script: &str, guard: &str) -> (Value, i32, Duration) {
    let path = s.dir.path().join("end.toml");
    let text = format!(
        "[target.e]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", \"{}\"]\nbudget = \"1m\"\n",
        script.replace('\\', "\\\\").replace('"', "\\\"")
    );
    std::fs::write(&path, text).expect("write");
    let started = Instant::now();
    let out = s.run_env(
        &["run", "--config", path.to_str().expect("UTF-8"), "--json"],
        &[("FASTGATE_GUARD", guard)],
    );
    let doc = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
    (doc, code(&out), started.elapsed())
}

fn alive(pid: i32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| {
        s.rsplit(')')
            .next()
            .is_some_and(|r| !r.trim_start().starts_with('Z'))
    })
}

fn read_pid(path: &std::path::Path) -> i32 {
    std::fs::read_to_string(path)
        .expect("the pid file")
        .trim()
        .parse()
        .expect("a pid")
}

#[test]
fn output_that_is_not_utf8_is_shown_and_never_cuts_the_child_off() {
    let s = Sample::new();
    for guard in guards() {
        let script = "printf 'ok\\n\\377\\376 bad\\n'; i=0; while [ $i -lt 2000 ]; do echo after; i=$((i+1)); done";
        let (doc, exit, _) = run(&s, script, guard);
        assert_eq!(exit, 0, "guard {guard}: {doc}");
        let log = std::fs::read_to_string(doc["targets"][0]["log"].as_str().expect("a log"))
            .expect("the log");
        assert!(log.contains("\u{fffd}\u{fffd} bad"), "guard {guard}: {log}");
        assert_eq!(
            log.lines().filter(|l| *l == "after").count(),
            2000,
            "guard {guard}"
        );
    }
}

#[test]
fn a_process_left_running_after_the_command_is_killed_and_never_green() {
    let s = Sample::new();
    for guard in guards() {
        let pid_file = s.dir.path().join(format!("left-{guard}"));
        let script = format!(
            "sleep 300 </dev/null >/dev/null 2>&1 & echo $! > {}; echo done",
            pid_file.display()
        );
        let (doc, exit, took) = run(&s, &script, guard);
        assert_eq!(exit, 3, "guard {guard}: {doc}");
        assert!(doc.to_string().contains("FG6027"), "guard {guard}: {doc}");
        assert!(
            took < Duration::from_secs(40),
            "guard {guard}: took {took:?}"
        );
        assert!(
            !alive(read_pid(&pid_file)),
            "guard {guard}: the leftover still runs"
        );
    }
}

#[test]
fn a_process_holding_the_output_open_is_killed_after_the_grace() {
    let s = Sample::new();
    for guard in guards() {
        let pid_file = s.dir.path().join(format!("held-{guard}"));
        // The background process keeps stderr, the pipe fast-gate reads, open.
        let script = format!(
            "sleep 300 </dev/null >/dev/null & echo $! > {}; echo done",
            pid_file.display()
        );
        let (doc, exit, took) = run(&s, &script, guard);
        assert_eq!(exit, 3, "guard {guard}: {doc}");
        assert!(
            took < Duration::from_secs(40),
            "guard {guard}: took {took:?}"
        );
        assert!(
            !alive(read_pid(&pid_file)),
            "guard {guard}: the holder still runs"
        );
    }
}

#[test]
fn a_signal_stops_every_process_of_the_run_and_exits_130() {
    let s = Sample::new();
    for guard in guards() {
        let pid_file = s.dir.path().join(format!("sig-{guard}"));
        let path = s.dir.path().join("sig.toml");
        let script = format!("sleep 300 & echo $! > {}; wait", pid_file.display());
        let text = format!(
            "[target.e]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", \"{script}\"]\nbudget = \"10m\"\n"
        );
        std::fs::write(&path, text).expect("write");
        let fastgate = s.home.path().join("fastgate");
        let mut child = Command::new(env!("CARGO_BIN_EXE_fast-gate"))
            .args(["run", "--config", path.to_str().expect("UTF-8")])
            .current_dir(s.dir.path())
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", s.home.path())
            .envs(
                ["XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"]
                    .into_iter()
                    .filter_map(|k| std::env::var_os(k).map(|v| (k, v))),
            )
            .env("FASTGATE_HOME", &fastgate)
            .env("FASTGATE_GUARD", guard)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("starts");
        let started = Instant::now();
        let written = || std::fs::read_to_string(&pid_file).is_ok_and(|t| t.ends_with('\n'));
        while !written() && started.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let pid = read_pid(&pid_file);
        Command::new("kill")
            .args(["-INT", &child.id().to_string()])
            .status()
            .expect("kill runs");
        let status = child.wait().expect("waits");
        assert_eq!(status.code(), Some(130), "guard {guard}");
        let gone = Instant::now();
        while alive(pid) && gone.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            !alive(pid),
            "guard {guard}: the run's test still runs after the signal"
        );
    }
}

#[test]
fn a_wrappers_own_scope_in_the_targets_slice_has_swap_off() {
    if common::guard_off() {
        return;
    }
    let s = Sample::new();
    // The scope's grandparent is the run's slice, which holds the limit for everything below it.
    let script = "systemd-run --user --scope --quiet --collect --slice=$FASTGATE_SLICE -- sh -c 'p=$(cut -d: -f3 /proc/self/cgroup); test \"$(cat /sys/fs/cgroup$(dirname $(dirname $p))/memory.swap.max)\" = 0'";
    let (doc, exit, _) = run(&s, script, "required");
    assert_eq!(exit, 0, "{doc}");
}

/// A script that starts `sleep 300` in fast-gate's own process group, which its parent, fast-gate
/// itself with the guard off, shares with whatever fast-gate starts beside the targets, and writes
/// its ID to `pid_file`.
fn joins_fast_gates_group(pid_file: &std::path::Path) -> String {
    format!(
        "pg=$(ps -o pgid= -p $PPID | tr -d ' '); /usr/bin/perl -e 'setpgrp(0, $ARGV[0]) or die qq(setpgrp: $!); exec qq(sleep), 300' \"$pg\" </dev/null >/dev/null 2>&1 & echo $! > {}; echo done",
        pid_file.display()
    )
}

/// Kills a process the test started, whatever the run did with it.
fn tidy(pid: i32) {
    let _ = Command::new("kill")
        .args(["-KILL", &pid.to_string()])
        .status();
}

#[test]
fn a_leftover_in_fast_gates_own_group_is_never_clean_for_a_target_or_a_step() {
    let s = Sample::new();
    for which in ["target", "step"] {
        let pid_file = s.dir.path().join(format!("joined-{which}"));
        let script = joins_fast_gates_group(&pid_file)
            .replace('\\', "\\\\")
            .replace('"', "\\\"");
        let text = match which {
            "target" => format!(
                "[target.e]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", \"{script}\"]\nbudget = \"1m\"\n"
            ),
            _ => format!(
                "[step.s]\ncommand = [\"sh\", \"-c\", \"{script}\"]\n\n\
                 [target.e]\nrunner = \"command\"\ncommand = [\"true\"]\nneeds = [\"s\"]\n"
            ),
        };
        let path = s.dir.path().join(format!("joined-{which}.toml"));
        std::fs::write(&path, text).expect("write");
        let out = s.run_env(
            &["run", "--config", path.to_str().expect("UTF-8"), "--json"],
            &[("FASTGATE_GUARD", "off")],
        );
        let doc: Value = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
        let pid = read_pid(&pid_file);
        let survived = alive(pid);
        tidy(pid);
        assert_eq!(code(&out), 3, "{which}: {doc}");
        assert!(!survived, "{which}: the leftover still runs");
    }
}

#[test]
fn a_signal_stops_processes_started_while_the_run_is_being_stopped() {
    let s = Sample::new();
    for guard in guards() {
        let pid_file = s.dir.path().join(format!("born-{guard}"));
        let path = s.dir.path().join("born.toml");
        // Eight loops each start a sleeper every few milliseconds, so some are born while the
        // signal's kills are under way.
        let script = format!(
            "for i in 1 2 3 4 5 6 7 8; do (while :; do sleep 300 </dev/null >/dev/null 2>&1 & echo $! >> {}; sleep 0.002; done) & done; wait",
            pid_file.display()
        );
        let text = format!(
            "[target.e]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", \"{script}\"]\nbudget = \"10m\"\n"
        );
        std::fs::write(&path, text).expect("write");
        let mut child = Command::new(env!("CARGO_BIN_EXE_fast-gate"))
            .args(["run", "--config", path.to_str().expect("UTF-8")])
            .current_dir(s.dir.path())
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", s.home.path())
            .envs(
                ["XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"]
                    .into_iter()
                    .filter_map(|k| std::env::var_os(k).map(|v| (k, v))),
            )
            .env("FASTGATE_HOME", s.home.path().join("fastgate"))
            .env("FASTGATE_GUARD", guard)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("starts");
        let started = Instant::now();
        let enough = || std::fs::read_to_string(&pid_file).is_ok_and(|t| t.lines().count() > 200);
        while !enough() && started.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(20));
        }
        Command::new("kill")
            .args(["-INT", &child.id().to_string()])
            .status()
            .expect("kill runs");
        let status = child.wait().expect("waits");
        std::thread::sleep(Duration::from_millis(300));
        let pids: Vec<i32> = std::fs::read_to_string(&pid_file)
            .expect("pids")
            .lines()
            .filter_map(|l| l.trim().parse().ok())
            .collect();
        let survivors: Vec<i32> = pids.iter().copied().filter(|p| alive(*p)).collect();
        survivors.iter().for_each(|p| tidy(*p));
        assert_eq!(status.code(), Some(130), "guard {guard}");
        assert!(
            survivors.is_empty(),
            "guard {guard}: {} of {} sleepers outlived the stop",
            survivors.len(),
            pids.len()
        );
    }
}

#[test]
fn a_child_that_prints_without_a_pause_is_still_stopped_at_its_cap() {
    let s = Sample::new();
    let path = s.dir.path().join("busy.toml");
    // The budget's cap is 3s; the loop would print for 20s.
    std::fs::write(
        &path,
        "[target.e]\nrunner = \"command\"\ncommand = [\"timeout\", \"20\", \"sh\", \"-c\", \"while :; do echo x; done\"]\nbudget = \"1s\"\n",
    )
    .expect("write");
    let started = Instant::now();
    let out = s.run_env(
        &["run", "--config", path.to_str().expect("UTF-8"), "--json"],
        &[],
    );
    let took = started.elapsed();
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
    assert!(took < Duration::from_secs(15), "took {took:?}");
    assert_ne!(code(&out), 0, "{doc}");
}

#[test]
fn a_whole_command_with_no_budget_is_stopped_at_the_targets_timeout() {
    let s = Sample::new();
    let path = s.dir.path().join("unbudgeted.toml");
    std::fs::write(
        &path,
        "[target.e]\nrunner = \"command\"\ncommand = [\"sleep\", \"30\"]\ntimeout = \"2s\"\n",
    )
    .expect("write");
    let started = Instant::now();
    let out = s.run_env(
        &["run", "--config", path.to_str().expect("UTF-8"), "--json"],
        &[],
    );
    let took = started.elapsed();
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
    assert!(took < Duration::from_secs(20), "took {took:?}");
    assert_ne!(code(&out), 0, "{doc}");
}

#[test]
fn a_leftover_whose_first_thread_ended_while_another_works_is_still_found() {
    let s = Sample::new();
    let pid_file = s.dir.path().join("threads.pid");
    let work = s.dir.path().join("threads.py");
    std::fs::write(
        &work,
        format!(
            "import ctypes, os, threading, time\n\
             threading.Thread(target=time.sleep, args=(120,)).start()\n\
             open({:?}, 'w').write(str(os.getpid()))\n\
             ctypes.CDLL(None).pthread_exit(None)\n",
            pid_file.to_str().expect("UTF-8")
        ),
    )
    .expect("write");
    // Its leader shows as ended in its own stat while its second thread still runs.
    let script = format!(
        "/usr/bin/python3 {} </dev/null >/dev/null 2>&1 & while [ ! -s {} ]; do sleep 0.05; done; sleep 0.2; echo done",
        work.display(),
        pid_file.display()
    );
    let (doc, exit, _) = run(&s, &script, "off");
    let pid = read_pid(&pid_file);
    let threads_left = std::fs::read_dir(format!("/proc/{pid}/task")).map_or(0, |t| t.count());
    if threads_left > 0 {
        let _ = Command::new("kill").args(["-9", &pid.to_string()]).status();
    }
    assert_eq!(exit, 3, "work left running is never green: {doc}");
    assert_eq!(threads_left, 0, "the leftover was killed");
}

#[test]
fn a_time_limit_too_long_for_the_clock_could_not_run_and_never_panics() {
    let s = Sample::new();
    let path = s.dir.path().join("long.toml");
    std::fs::write(
        &path,
        "[target.e]\nrunner = \"command\"\ncommand = [\"true\"]\ntimeout = \"18446744073709551615s\"\n",
    )
    .expect("write");
    let out = s.run_env(
        &["run", "--config", path.to_str().expect("UTF-8"), "--json"],
        &[("FASTGATE_GUARD", "off")],
    );
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
    assert_eq!(
        code(&out),
        3,
        "{doc} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(doc["targets"][0]["status"], "not_run", "{doc}");
}

#[test]
fn git_that_reads_the_commit_never_runs_beside_a_target_with_the_guard_off() {
    let s = Sample::new();
    let bin = s.dir.path().join(".slow-git");
    std::fs::create_dir(&bin).expect("mkdir");
    let real = String::from_utf8(
        Command::new("sh")
            .args(["-c", "command -v git"])
            .output()
            .expect("sh")
            .stdout,
    )
    .expect("UTF-8");
    let stand_in = bin.join("git");
    std::fs::write(&stand_in, format!(
            "#!/bin/sh\ncase \"$*\" in *\"rev-parse --verify --quiet HEAD\"*) sleep 12;; esac\nexec {} \"$@\"\n",
            real.trim()
        ))
        .expect("write");
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&stand_in, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").expect("PATH"));
    let config = s.dir.path().join("quick.toml");
    std::fs::write(
        &config,
        "[target.e]\nrunner = \"command\"\ncommand = [\"true\"]\nbudget = \"1m\"\n",
    )
    .expect("write");
    let out = s.run_env(
        &["run", "--config", config.to_str().expect("UTF-8"), "--json"],
        &[("FASTGATE_GUARD", "off"), ("PATH", &path)],
    );
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
    assert_eq!(code(&out), 0, "fast-gate's own git is no leftover: {doc}");
}

#[test]
fn the_next_run_sweeps_the_private_output_of_a_killed_run() {
    let s = Sample::new();
    let runtime = tempfile::tempdir_in("/dev/shm").expect("private tmpfs runtime");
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
    let mut child = Command::new(env!("CARGO_BIN_EXE_fast-gate"))
        .args(["run", "--config", project.to_str().expect("path")])
        .current_dir(s.dir.path())
        .env("XDG_RUNTIME_DIR", runtime.path())
        .env("FASTGATE_HOME", &fastgate)
        .env("FASTGATE_GUARD", "off")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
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
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "producer didn't start"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    let (pid, path) = marker
        .trim_end()
        .split_once('\n')
        .expect("producer and path");
    let pid = pid.parse().expect("producer pid");
    let raw = std::path::Path::new(path);
    let run = raw.ancestors().nth(3).expect("scratch run");
    let tmp = runtime.path().join("fastgate/scratch");
    let active = raw.exists() && run.starts_with(&tmp);
    child.kill().expect("SIGKILL");
    child.wait().expect("reap run");
    tidy(pid);
    assert!(active, "{raw:?} was not in the private runtime scratch");
    assert!(
        raw.is_file(),
        "the process died before it could clean its output"
    );
    let out = s.run_env(
        &["run", "--json"],
        &[
            ("XDG_RUNTIME_DIR", runtime.path().to_str().expect("path")),
            ("FASTGATE_GUARD", "off"),
        ],
    );
    assert_eq!(code(&out), 0, "{}", common::stdout(&out));
    assert!(!run.exists(), "the next run left {run:?} behind");
}
