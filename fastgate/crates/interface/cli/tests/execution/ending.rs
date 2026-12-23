//! How a target's work ends: work that had to be killed is never green, output that is not UTF-8
//! never cuts a child off, a signal stops every process of the run, and the guard's swap limit
//! holds for every scope in the run, a wrapper's own included.
//!
//! Each case runs with the guard on, when this machine has one, and off, because each mode finds
//! and kills a tree its own way.

use crate::common;
use crate::common::{Sample, alive, code, tidy, write_script};
use serde_json::Value;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const SHORT_RETIREMENT: (&str, &str) = ("FG_TEST_SHORT_RETIREMENT", "1");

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
fn run(s: &Sample, script: &str, guard: &str, settings: &[(&str, &str)]) -> (Value, i32, Duration) {
    let path = s.dir.path().join("end.toml");
    let script = serde_json::to_string(script).expect("quote the fixture command");
    let text = format!(
        "[target.e]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", {script}]\nbudget = \"1m\"\n"
    );
    crate::common::write_project(&path, text).expect("write");
    let mut env = vec![("FASTGATE_GUARD", guard)];
    env.extend_from_slice(settings);
    let (out, took) = s.timed_run(
        &["run", "--config", path.to_str().expect("UTF-8"), "--json"],
        &env,
    );
    let doc = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
    (doc, code(&out), took)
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
        let (doc, exit, _) = run(&s, script, guard, &[]);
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
        let (doc, exit, took) = run(&s, &script, guard, &[SHORT_RETIREMENT]);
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

/// systemd removes a stopped slice in its own time, so what the slice says of kills for memory
/// must be read before the stop. One target rarely loses that race, and several at once do.
#[test]
fn a_stopped_leftover_never_reads_as_a_possible_kill_for_memory() {
    if common::guard_off() {
        return;
    }
    let s = Sample::new();
    let target = |i: usize| {
        let script = "sleep 300 </dev/null >/dev/null 2>&1 & echo done";
        format!(
            "[target.t{i}]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", \"{script}\"]\nbudget = \"1m\"\n"
        )
    };
    let config: String = (0..8).map(target).collect();
    s.write("fastgate.toml", &common::bounded(config));
    let (doc, _) = s.json_env(&["run", "--no-fail-fast"], &[SHORT_RETIREMENT]);
    let said = doc["diagnostics"].as_array().expect("diagnostics");
    let causes: Vec<_> = said.iter().map(|d| d["cause"].as_str().unwrap()).collect();
    assert_eq!(causes.len(), 8, "{causes:#?}");
    let left = |cause: &&str| cause.contains("processes it left running");
    assert!(causes.iter().all(left), "{causes:#?}");
}

#[test]
fn a_process_holding_the_output_open_is_killed_after_the_grace() {
    let s = Sample::new();
    for guard in guards() {
        let pid_file = s.dir.path().join(format!("held-{guard}"));
        // The background process keeps stderr, the pipe fastgate reads, open.
        let script = format!(
            "sleep 300 </dev/null >/dev/null & echo $! > {}; echo done",
            pid_file.display()
        );
        let (doc, exit, _) = run(&s, &script, guard, &[SHORT_RETIREMENT]);
        assert_eq!(exit, 3, "guard {guard}: {doc}");
        let wall_ms = doc["targets"][0]["wall_ms"]
            .as_f64()
            .expect("target wall time");
        assert!(
            wall_ms < 10_000.0,
            "guard {guard}: the fixture paid the production grace: {doc}"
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
        crate::common::write_project(&path, text).expect("write");
        let mut child = s
            .command()
            .args(["run", "--config", path.to_str().expect("UTF-8")])
            .env("FASTGATE_GUARD", guard)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("starts");
        let started = s.await_admission(&mut child);
        let written = || std::fs::read_to_string(&pid_file).is_ok_and(|t| t.ends_with('\n'));
        while !written() && started.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let ready = written();
        Command::new("kill")
            .args(["-INT", &child.id().to_string()])
            .status()
            .expect("kill runs");
        let status = child.wait().expect("waits");
        assert_eq!(status.code(), Some(130), "guard {guard}");
        assert!(ready, "guard {guard}: no producer PID after admission");
        let pid = read_pid(&pid_file);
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
    let (doc, exit, _) = run(&s, script, "required", &[]);
    assert_eq!(exit, 0, "{doc}");
}

/// A script that starts `sleep 300` in fastgate's own process group, which its parent, fastgate
/// itself with the guard off, shares with whatever fastgate starts beside the targets, and writes
/// its ID to `pid_file`.
fn joins_fastgates_group(pid_file: &std::path::Path) -> String {
    format!(
        r#"pg=$(ps -o pgid= -p $PPID | tr -d ' ')
/usr/bin/perl -e '
    setpgrp(0, $ARGV[0]) or die qq(setpgrp: $!);
    open(my $ready, ">", $ARGV[1]) or die qq(ready: $!);
    print $ready $$;
    close($ready) or die qq(close ready: $!);
    exec qq(sleep), 300;
' "$pg" {pid_file} </dev/null >/dev/null 2>&1 &
while [ ! -s {pid_file} ]; do sleep 0.02; done
echo done"#,
        pid_file = pid_file.display()
    )
}

#[test]
fn a_leftover_in_fastgates_own_group_is_never_clean_for_a_target() {
    let s = Sample::new();
    let pid_file = s.dir.path().join("joined-target");
    let (doc, exit, _) = run(
        &s,
        &joins_fastgates_group(&pid_file),
        "off",
        &[SHORT_RETIREMENT],
    );
    let pid = read_pid(&pid_file);
    let survived = alive(pid);
    tidy(pid);
    assert_eq!(exit, 3, "{doc}");
    assert!(!survived, "the leftover still runs");
}

#[test]
fn a_prepare_fails_when_retirement_kills_a_descendant() {
    let s = Sample::new();
    crate::common::write_project(
        s.dir.path().join("fastgate.toml"),
        r#"
[step.s]
command = ["sh", "-ec", 'sleep 300 </dev/null >/dev/null 2>&1 & echo child-started']

[target.e]
runner = "command"
needs = ["s"]
command = ["touch", "consumer-started"]
"#,
    )
    .unwrap();
    let (doc, out) = s.json(&["run", "e"]);
    assert_eq!(code(&out), 3, "{doc}");
    let log = std::fs::read_to_string(doc["steps"][0]["log"].as_str().unwrap()).unwrap();
    assert!(log.contains("child-started"), "{log}");
    assert!(
        log.contains("FG6027") && log.contains("were killed"),
        "{log}"
    );
    assert_eq!(doc["steps"][0]["passed"], false, "{doc}");
    assert!(!s.dir.path().join("consumer-started").exists());
}

#[test]
fn a_signal_stops_processes_started_while_the_run_is_being_stopped() {
    let s = Sample::new();
    for guard in guards() {
        let pid_file = s.dir.path().join(format!("born-{guard}"));
        let path = s.dir.path().join("born.toml");
        let script = serde_json::to_string(&racing_sleepers(&pid_file)).expect("quote the script");
        let text = format!(
            "[target.e]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", {script}]\nbudget = \"10m\"\n"
        );
        crate::common::write_project(&path, text).expect("write");
        let mut child = s
            .command()
            .args(["run", "--json", "--config", path.to_str().expect("UTF-8")])
            .env("FASTGATE_GUARD", guard)
            // The live sleepers alone can use more than 512 MiB.
            .env(common::LIGHT_JOBS.0, "1024")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("starts");
        let started = s.await_admission(&mut child);
        let enough = || std::fs::read_to_string(&pid_file).is_ok_and(|t| t.lines().count() > 200);
        while !enough() && started.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let ready = enough();
        Command::new("kill")
            .args(["-INT", &child.id().to_string()])
            .status()
            .expect("kill runs");
        let out = child.wait_with_output().expect("waits");
        assert!(
            ready,
            "guard {guard}: insufficient producer PIDs after admission"
        );
        std::thread::sleep(Duration::from_millis(300));
        let pids: Vec<i32> = std::fs::read_to_string(&pid_file)
            .expect("pids")
            .lines()
            .filter_map(|l| l.trim().parse().ok())
            .collect();
        let survivors: Vec<i32> = pids.iter().copied().filter(|p| alive(*p)).collect();
        survivors.iter().for_each(|p| tidy(*p));
        assert_eq!(
            out.status.code(),
            Some(130),
            "guard {guard}: {}\n{}",
            common::stdout(&out),
            common::stderr(&out)
        );
        assert!(
            survivors.is_empty(),
            "guard {guard}: {} of {} sleepers outlived the stop",
            survivors.len(),
            pids.len()
        );
    }
}

/// Keep replacing sleepers through shutdown while bounding the number that can accumulate.
fn racing_sleepers(pid_file: &std::path::Path) -> String {
    let path = pid_file.display();
    format!(
        r#"for i in 1 2 3 4 5 6 7 8; do (
    set --
    while :; do
        sleep 300 </dev/null >/dev/null 2>&1 &
        pid=$!
        printf '%s\n' "$pid" >> "{path}"
        if [ "$#" -eq 32 ]; then
            kill "$1" 2>/dev/null || :
            wait "$1" 2>/dev/null || :
            shift
        fi
        set -- "$@" "$pid"
        sleep 0.002
    done
) & done
wait"#
    )
}

#[test]
fn a_child_that_prints_without_a_pause_is_still_stopped_at_its_cap() {
    use fastgate_exec::process::drain::Termination;
    let result = super::time_cap::drain_writer(Duration::from_millis(600));
    assert_eq!(result.termination, Termination::WorkloadCap);
    assert_eq!(result.signal, Some(9));
}

#[test]
fn a_whole_command_with_no_budget_is_stopped_at_the_targets_timeout() {
    let s = Sample::new();
    let path = s.dir.path().join("unbudgeted.toml");
    crate::common::write_project(
        &path,
        "[target.e]\nrunner = \"command\"\ncommand = [\"timeout\", \"30\", \"sh\", \"-c\", \"echo started > started; while :; do echo x; done\"]\ntimeout = \"2s\"\n",
    )
    .expect("write");
    let (out, took) = s.timed_run(
        &["run", "--config", path.to_str().expect("UTF-8"), "--json"],
        &[],
    );
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
    assert!(took < Duration::from_secs(20), "took {took:?}");
    assert!(s.dir.path().join("started").exists(), "{doc}");
    assert!(matches!(code(&out), 1 | 3), "{doc}");
    assert_eq!(doc["failures"][0]["why"], "timed_out", "{doc}");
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
        r#"/usr/bin/python3 {work} </dev/null >/dev/null 2>&1 &
while [ ! -s {pid_file} ]; do sleep 0.02; done
pid=$(cat {pid_file})
while ! grep -q ') Z ' /proc/$pid/task/$pid/stat; do sleep 0.02; done
[ "$(ls /proc/$pid/task | wc -l)" -gt 1 ] || exit 7
echo leader-ended-with-live-thread"#,
        work = work.display(),
        pid_file = pid_file.display(),
    );
    let (doc, exit, _) = run(&s, &script, "off", &[SHORT_RETIREMENT]);
    let log = std::fs::read_to_string(doc["targets"][0]["log"].as_str().expect("target log"))
        .expect("read target log");
    assert!(log.contains("leader-ended-with-live-thread"), "{log}");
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
    crate::common::write_project(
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
    let diagnostics = doc["diagnostics"]
        .as_array()
        .expect("structured diagnostic");
    assert!(
        diagnostics.iter().any(|d| d["code"] == "FG8011"
            && d["cause"]
                .as_str()
                .is_some_and(|cause| cause.contains("too large"))),
        "{doc}"
    );
}

#[test]
fn git_that_reads_the_commit_never_runs_beside_a_target_with_the_guard_off() {
    let s = Sample::new();
    let bin = s.dir.path().join(".slow-git");
    write_commit_probe(&bin);
    let entered = bin.join("commit-probe-entered");
    let work = s.dir.path().join("target-started");
    let overlap = bin.join("commit-probe-overlap");
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").expect("PATH"));
    let config = s.dir.path().join("quick.toml");
    crate::common::write_project(
        &config,
        r#"
[target.e]
runner = "command"
command = ["sh", "-ec", ": > target-started; sleep 0.1"]
budget = "1m"
"#,
    )
    .expect("write");
    let out = s.run_env(
        &["run", "--config", config.to_str().expect("UTF-8"), "--json"],
        &[
            ("FASTGATE_GUARD", "off"),
            ("PATH", &path),
            ("FIXTURE_GIT_ENTERED", entered.to_str().unwrap()),
            ("FIXTURE_GIT_WORK", work.to_str().unwrap()),
            ("FIXTURE_GIT_OVERLAP", overlap.to_str().unwrap()),
            SHORT_RETIREMENT,
        ],
    );
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
    assert!(entered.is_file(), "the commit probe must run: {doc}");
    assert!(work.is_file(), "the target must run: {doc}");
    assert!(!overlap.is_file(), "Git ran beside the target: {doc}");
    assert_eq!(code(&out), 0, "fastgate's own git is no leftover: {doc}");
}

fn write_commit_probe(bin: &std::path::Path) {
    std::fs::create_dir(bin).expect("mkdir");
    let real = String::from_utf8(
        Command::new("sh")
            .args(["-c", "command -v git"])
            .output()
            .expect("sh")
            .stdout,
    )
    .expect("UTF-8");
    let stand_in = bin.join("git");
    // The probe must stay alive longer than the fixture's 500 ms retirement grace,
    // even if the target already started before Git reached this invocation.
    write_script(
        &stand_in,
        &format!(
            r#"#!/bin/sh
set -e
case "$*" in
  *"rev-parse --verify --quiet HEAD"*)
    : > "$FIXTURE_GIT_ENTERED"
    [ ! -e "$FIXTURE_GIT_WORK" ] || : > "$FIXTURE_GIT_OVERLAP"
    sleep 1
    [ ! -e "$FIXTURE_GIT_WORK" ] || : > "$FIXTURE_GIT_OVERLAP"
    ;;
esac
exec {} "$@"
"#,
            real.trim()
        ),
    );
}

/// The log says only when the command itself ended, so the wait after it needs a name.
#[test]
fn a_report_names_what_a_target_left_running_and_the_wait_for_it() {
    let s = Sample::new();
    let script = |name: &str, script: &str| {
        let script = serde_json::to_string(script).expect("quote the script");
        format!(
            "[target.{name}]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", {script}]\nbudget = \"1m\"\n"
        )
    };
    let quiet = "</dev/null >/dev/null 2>&1";
    let config = [
        script("holds", "sleep 301 </dev/null & :"),
        script("quiet", &format!("sleep 302 {quiet} & :")),
    ];
    s.write("fastgate.toml", &common::bounded(config.concat()));
    let sleep = common::program("sleep");
    for guard in guards() {
        let env = [SHORT_RETIREMENT, ("FASTGATE_GUARD", guard)];
        let (doc, out) = s.json_env(&["run", "--no-fail-fast"], &env);
        assert_eq!(code(&out), 3, "{doc}");
        common::conforms(&s, &["run"], &doc);
        for name in ["holds", "quiet"] {
            let target = common::target(&doc, name);
            let left = &target["left_running"];
            assert_eq!(left["program"], sleep, "{guard}: {target}");
            assert_eq!(left["stopped"], true, "{guard}: {target}");
            let waited = left["waited_ms"].as_u64().expect("a wait");
            assert!((500..10_000).contains(&waited), "{guard}: {target}");
            let log = std::fs::read_to_string(target["log"].as_str().unwrap()).unwrap();
            let line = format!("for `{sleep}`, which the target left running, then stopped it");
            assert_eq!(log.matches(&line).count(), 1, "{guard}: {log}");
        }
        let told = common::stdout(&s.run_env(&["run", "--no-fail-fast"], &env));
        let line = "target `quiet`: fastgate waited ";
        assert_eq!(told.matches(line).count(), 1, "{guard}: {told}");
        let line = format!("for `{sleep}`, which it left running, then stopped it");
        assert_eq!(told.matches(&line).count(), 2, "{guard}: {told}");
    }
}

/// The words of a process can hold a secret that fastgate knows nothing of, so it never tells them.
#[test]
fn the_words_of_a_leftover_are_told_nowhere() {
    const SECRETS: [&str; 2] = ["live-word-417", "live-key-418"];
    let s = Sample::new();
    let [password, key] = SECRETS;
    let words = format!("psql postgres://ana:{password}@db/test --api-key={key}");
    let leaves = |to: &str| format!("sh -c 'sleep 303; :' {words} </dev/null {to} &\n");
    // One holds the command's output open, and one only outlives it.
    let scripts = [("holds", ""), ("quiet", ">/dev/null 2>&1")];
    let target = |(name, to): (&str, &str)| {
        s.write(&format!("{name}.sh"), &leaves(to));
        format!(
            "[target.{name}]\nrunner = \"command\"\ncommand = [\"sh\", \"{name}.sh\"]\nbudget = \"1m\"\n"
        )
    };
    let config = scripts.map(target).concat();
    s.write("fastgate.toml", &common::bounded(config));
    for guard in guards() {
        let env = [SHORT_RETIREMENT, ("FASTGATE_GUARD", guard)];
        let (doc, out) = s.json_env(&["run", "--no-fail-fast"], &env);
        assert_eq!(code(&out), 3, "{doc}");
        let text = s.run_env(&["run", "--no-fail-fast"], &env);
        for secret in SECRETS {
            for out in [&out, &text] {
                let told = common::stdout(out) + &common::stderr(out);
                assert!(!told.contains(secret), "{guard}: {told}");
            }
            let files = common::files_with(s.home.path(), secret);
            assert!(files.is_empty(), "{guard}: {files:?}");
        }
        for (name, _) in scripts {
            let left = &common::target(&doc, name)["left_running"];
            assert_eq!(left["program"], common::program("sh"), "{guard}: {doc}");
        }
    }
}

/// Nothing had to be stopped, so the run stays green and only the time is told.
#[test]
fn a_leftover_that_ends_by_itself_is_named_and_stays_green() {
    let s = Sample::new();
    for guard in guards() {
        let script = "sleep 1.7 </dev/null >/dev/null 2>&1 & :";
        let (doc, exit, _) = run(&s, script, guard, &[]);
        assert_eq!(exit, 0, "guard {guard}: {doc}");
        let left = &doc["targets"][0]["left_running"];
        assert_eq!(
            left["program"],
            common::program("sleep"),
            "guard {guard}: {doc}"
        );
        assert_eq!(left["stopped"], false, "guard {guard}: {doc}");
        let waited = left["waited_ms"].as_u64().expect("a wait");
        assert!((1_000..9_000).contains(&waited), "guard {guard}: {doc}");
    }
}
