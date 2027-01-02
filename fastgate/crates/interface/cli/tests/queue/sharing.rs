//! Suites that start together share the machine's threads once an earlier run has measured them.

mod widths;

use super::{Bg, launched, sample};
use crate::common::FIXED_QUEUE as FIXED;
use crate::common::busy::{piped, until_beside, until_beside_all};
use std::time::Duration;

#[test]
fn two_measured_suites_that_wait_together_get_half_of_the_threads_each() {
    if crate::common::guard_off() {
        return;
    }
    let sample = sample();
    let file = |name: &str| sample.dir.path().join(name);
    // Writes its width, then sleeps until it may end, so it keeps almost no thread busy.
    let body = "echo \"$FASTGATE_LEASE_THREADS\" > \"$0.width\"; \
                until [ -e \"$0.end\" ]; do sleep 0.02; done";
    let start = |run: &str, threads: &str| {
        let sized = ["queue", "exec", "--run", run, "--threads", threads];
        let work = ["--memory", "64MiB", "--estimate", "work"];
        let args = [&sized[..], &work, &["--", "sh", "-c", body, run]].concat();
        Bg::spawn(&sample, &args, &[FIXED], std::process::Stdio::null(), None)
    };
    let end = |run: &str, mut bg: Bg| {
        std::fs::write(file(&format!("{run}.end")), "").expect("lets it end");
        assert_eq!(bg.ends(), Some(0), "{run}");
    };
    let width = |run: &str| {
        let text = std::fs::read_to_string(file(&format!("{run}.width"))).expect("its width");
        text.trim().parse::<u32>().expect("a count")
    };

    let mut first = start("first", "1-16");
    launched(&sample, "first", &mut first);
    std::thread::sleep(Duration::from_millis(500));
    end("first", first);
    assert_eq!(width("first"), 16, "alone, a run gets every thread");

    let mut holder = start("holder", "16");
    launched(&sample, "holder", &mut holder);
    let mut left = start("left", "1-16");
    let mut right = start("right", "1-16");
    until_beside_all(
        &mut [&mut left.child, &mut right.child],
        "both runs wait",
        || sample.queue_entries("tickets").count() >= 2,
    );
    end("holder", holder);
    launched(&sample, "left", &mut left);
    launched(&sample, "right", &mut right);
    end("left", left);
    end("right", right);
    assert_eq!((width("left"), width("right")), (8, 8));
}

#[test]
fn a_run_reserve_report_includes_a_live_peers_protection() {
    let app = "paths: ['**']\ncustom: { unit: { type: test, run: ['true'], reads: [] } }\n";
    let s = crate::common::Sample::with_config(&[("boundaries/app.yaml", app)]);
    let _peer = ordinary_peer(&s);
    let log = s.home.path().join("fastgate/logs/now/run.log");
    let (doc, out) = s.json_env(
        &[
            "run",
            "app.unit",
            "--no-cache",
            "--log",
            log.to_str().unwrap(),
            "--set",
            "reserve.cpu=0",
            "--set",
            "reserve.memory=0%",
            "--set",
            "reserve.memory-floor=1MiB",
        ],
        &[FIXED],
    );
    assert!(out.status.success(), "{doc}");
    assert_eq!(doc["reserve"]["cpu"], "0");
    let grant = &doc["admission"];
    assert_eq!(grant["reserve_threads"], 4, "{doc}");
    assert_eq!(grant["reserve_memory_bytes"], 8_u64 << 30);
    assert_eq!(grant["memory_floor_bytes"], 1536_u64 << 20);
    assert_eq!(grant["run_id"], doc["run_id"]);
    assert!((1..=12).contains(&grant["threads"].as_u64().unwrap()));
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(log.with_file_name("run.report.json")).unwrap())
            .unwrap();
    assert_eq!(saved["admission"], *grant);
}

fn ordinary_peer(s: &crate::common::Sample) -> Bg {
    Bg::held(
        s,
        &[
            "queue",
            "exec",
            "--json",
            "--edit",
            "--run",
            "peer",
            "--threads",
            "1",
            "--memory",
            super::EXEC_FIXTURE_MEMORY,
            "--",
            "/bin/bash",
            "-c",
            &super::held::hold_script(),
        ],
        &[FIXED],
    )
}

/// A held peer leaves just one of the sixteen fixture CPUs. The first target
/// cannot finish until another target starts, so no completion can cause a retry.
#[test]
fn a_peer_exit_grows_a_live_run_while_its_first_command_is_blocked() {
    if crate::common::guard_off() {
        return;
    }
    // With a size for each thread, the threads it takes bring their memory.
    for per_thread in ["256", "0"] {
        let s = sample();
        s.config(&GROW);
        let peer = Bg::held(
            &s,
            &[
                "queue",
                "exec",
                "--run",
                "peer",
                "--threads",
                "15",
                "--memory",
                "128MiB",
                "--",
                "/bin/bash",
                "-c",
                &super::held::hold_script(),
            ],
            &[FIXED],
        );
        let ready = start_signal(&s);
        let mut run = piped(
            s.command()
                .env(FIXED.0, FIXED.1)
                .env("FG_TEST_THREAD_MEMORY_MIB", per_thread)
                .args(["run", "--no-cache", "--json", "app.first", "app.second"]),
        );
        wait_for_first(&mut run, ready);
        drop(peer);
        let output = run.wait_with_output().unwrap();
        let doc = crate::common::stdout(&output);
        assert!(
            output.status.success(),
            "{doc} {}",
            crate::common::stderr(&output)
        );
        assert_eq!(
            std::fs::read_to_string(s.dir.path().join("width"))
                .unwrap()
                .trim(),
            "15",
            "{doc}"
        );
    }
}

fn start_signal(s: &crate::common::Sample) -> std::fs::File {
    use rustix::fs::{CWD, Mode, mkfifoat};
    for name in ["ready", "gate"] {
        mkfifoat(CWD, s.dir.path().join(name), Mode::RUSR | Mode::WUSR).unwrap();
    }
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(s.dir.path().join("ready"))
        .unwrap()
}

fn wait_for_first(run: &mut std::process::Child, ready: std::fs::File) {
    use rustix::event::{PollFd, PollFlags, poll};
    let now = Duration::ZERO.try_into().unwrap();
    until_beside(run, "the first command to start", || {
        poll(&mut [PollFd::new(&ready, PollFlags::IN)], Some(&now)).unwrap() == 1
    });
}

const GROW: [(&str, &str); 1] = [(
    "boundaries/app.yaml",
    r#"paths: ['**']
custom:
  first:
    type: test
    parallel: false
    run: [sh, -ec, "echo ready > ready; read ok < gate"]
    reads: []
    limit: 10s
  second:
    type: test
    parallel: true
    run: [sh, -ec, 'echo "$FASTGATE_LEASE_THREADS" > width; echo ok > gate']
    reads: []
    limit: 10s
"#,
)];

/// Three cases of one target end only once all three run at once, and so do two of its doctests. The
/// run starts on the one thread that a peer leaves, so the second case starts after the peer ended,
/// in the worker that began with one thread. The run has the memory for them all from the start, or
/// it starts with that of its one thread and gets the rest with the others.
#[test]
fn a_rust_target_uses_the_threads_its_run_gains_while_it_runs() {
    if crate::common::guard_off() {
        return;
    }
    for (first, each) in [("6144", "0"), ("2048", "1536")] {
        gains_threads_while_it_runs(first, each);
    }
}

/// With `first` MiB of memory at the start, and `each` MiB for every thread it gets.
fn gains_threads_while_it_runs(first: &str, each: &str) {
    let docs = (0..2).map(|n| {
        format!("/// ```\n/// marks::mark_and_wait(\"d{n}\", 5);\n/// ```\npub fn d{n}() {{}}\n")
    });
    let cases =
        (0..3).map(|n| format!("#[test] fn c{n}() {{ marks::mark_and_wait(\"c{n}\", 3); }}\n"));
    let cases: String = docs.chain(cases).collect();
    let rust = crate::runners::rust_pool::boundary("app: { packages: [app] }")
        + "custom: { other: { type: test, run: ['true'], reads: [] } }\n";
    let config = [("boundaries/rust.yaml", rust.as_str())];
    let s = crate::runners::rust_pool::workspace_of(&config, &[("app", &cases)]);
    super::set_home(&s, super::GLOBAL);
    let peer = ["queue", "exec", "--run", "peer", "--threads", "15"];
    let hold = super::held::hold_script();
    let held = ["--memory", "128MiB", "--", "/bin/bash", "-c", &hold];
    let peer = Bg::held(&s, &[&peer[..], &held].concat(), &[FIXED]);
    let mut run = piped(
        s.command()
            .env(FIXED.0, FIXED.1)
            .env(crate::common::LIGHT_JOBS.0, first)
            .env("FG_TEST_THREAD_MEMORY_MIB", each)
            .envs(crate::common::fixture::tool_homes())
            .args(["run", "rust.app", "rust.other", "--no-cache", "--json"]),
    );
    let marks = s.dir.path().join("case-marks");
    until_beside(&mut run, "a case ran", || marks.exists());
    drop(peer);
    let output = run.wait_with_output().unwrap();
    let doc = crate::common::stdout(&output);
    let errors = crate::common::stderr(&output);
    assert!(output.status.success(), "{doc}\n{errors}");
    for mark in ["c0", "c1", "c2", "d0", "d1"] {
        assert!(marks.join(mark).exists(), "{mark} did not run: {doc}");
    }
}

/// A running command with a full share at the old setting has more work ready.
#[test]
fn changing_the_home_reserve_grows_a_running_suite_without_a_peer_exit() {
    if crate::common::guard_off() {
        return;
    }
    let s = sample();
    s.config(&GROW);
    super::set_home(&s, &super::GLOBAL.replace("'0'", "'15'"));
    let ready = start_signal(&s);
    let mut run = piped(
        s.command()
            .env(FIXED.0, FIXED.1)
            .env("FG_TEST_THREAD_MEMORY_MIB", "256")
            .args(["run", "--no-cache", "--json", "app.first", "app.second"]),
    );
    wait_for_first(&mut run, ready);
    super::set_home(&s, super::GLOBAL);
    let output = run.wait_with_output().unwrap();
    let doc = crate::common::stdout(&output);
    assert!(
        output.status.success(),
        "{doc} {}",
        crate::common::stderr(&output)
    );
    assert_eq!(
        std::fs::read_to_string(s.dir.path().join("width"))
            .unwrap()
            .trim(),
        "15",
        "{doc}"
    );
}

#[test]
fn changing_the_home_reserve_wakes_a_waiter_beside_a_live_grant() {
    let s = sample();
    super::set_home(&s, "reserve: {cpu: 15, memory: 8GiB}\n");
    let _peer = ordinary_peer(&s);
    let mut next = super::Bg::spawn(
        &s,
        &[
            "queue",
            "exec",
            "--run",
            "next",
            "--threads",
            "1",
            "--memory",
            "64MiB",
            "--",
            "true",
        ],
        &[FIXED],
        std::process::Stdio::null(),
        None,
    );
    until_beside(&mut next.child, "waiting behind peer", || {
        s.queue_entries("tickets").count() == 1
    });
    super::set_home(&s, super::GLOBAL);
    let (doc, _) = s.json_env(&["queue"], &[FIXED]);
    let budget = &doc["queue"]["budget"];
    assert_eq!(budget["threads"], 16, "{doc}");
    assert_eq!(budget["reserve_memory"], 0, "{doc}");
    assert_eq!(next.ends(), Some(0));
}

#[test]
fn a_smaller_memory_budget_counts_the_live_grant_until_it_ends() {
    let s = sample();
    let peer = ordinary_peer(&s);
    super::set_home(&s, "reserve: {cpu: 0%, memory: 127GiB, memory-floor: 0%}\n");
    let args = [
        "queue",
        "exec",
        "--run",
        "next",
        "--threads",
        "1",
        "--memory",
        "1GiB",
        "--",
        "true",
    ];
    let mut next = super::Bg::spawn(&s, &args, &[FIXED], std::process::Stdio::null(), None);
    until_beside(&mut next.child, "waiting for the old grant", || {
        s.queue_entries("tickets").count() == 1
    });
    let (doc, _) = s.json_env(&["queue"], &[FIXED]);
    assert_eq!(doc["queue"]["budget"]["memory"], 1u64 << 30, "{doc}");
    assert_eq!(
        doc["queue"]["waiting"][0]["reason"]["kind"], "memory",
        "{doc}"
    );
    drop(peer);
    assert_eq!(next.ends(), Some(0));
}

/// A running build starts with one job and must see returned CPU through its
/// inherited jobserver. Its original environment cannot change after exec.
#[test]
fn a_cargo_command_can_take_threads_after_it_has_started() {
    grows_through(&[]);
}

#[test]
fn a_wrapped_cargo_command_can_take_threads_after_it_has_started() {
    grows_through(&["env", "BUILD_LABEL=test", "nice", "-n", "1"]);
}

fn grows_through(prefix: &[&str]) {
    use std::os::unix::fs::PermissionsExt;
    if crate::common::guard_off() {
        return;
    }
    let s = sample();
    let bin = s.dir.path().join("cargo");
    std::fs::write(
        &bin,
        r#"#!/bin/bash
set -eu
touch ready-cargo
if [[ ${CARGO_MAKEFLAGS:-} =~ jobserver-auth=([0-9]+),([0-9]+) ]]; then
    read -r -t 12 -N 1 -u "${BASH_REMATCH[1]}" token
    echo ok > got-token
else
    exit 2
fi
"#,
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let hold = super::held::hold_script();
    let peer = Bg::held(
        &s,
        &[
            "queue",
            "exec",
            "--run",
            "peer",
            "--threads",
            "15",
            "--memory",
            "128MiB",
            "--",
            "/bin/bash",
            "-c",
            &hold,
        ],
        &[FIXED],
    );
    let mut cmd = s.command();
    for key in ["CARGO_BUILD_JOBS", "CARGO_MAKEFLAGS", "MAKEFLAGS", "MFLAGS"] {
        cmd.env_remove(key);
    }
    let mut run = piped(
        cmd.env(FIXED.0, FIXED.1)
            .args([
                "queue",
                "exec",
                "--edit",
                "--threads",
                "1-16",
                "--memory",
                "256MiB",
                "--",
            ])
            .args(prefix)
            .arg(&bin)
            .arg("build"),
    );
    until_beside(&mut run, "Cargo is running", || {
        s.dir.path().join("ready-cargo").exists()
    });
    drop(peer);
    let output = run.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        crate::common::stderr(&output)
    );
    assert!(s.dir.path().join("got-token").exists());
}
