//! Suites that start together share the machine's threads once an earlier run has measured them.

mod widths;

use super::{Bg, launched, sample};
use crate::common::FIXED_QUEUE as FIXED;
use std::time::{Duration, Instant};

const PATIENCE: Duration = Duration::from_secs(20);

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
        assert_eq!(bg.ends(PATIENCE), Some(0), "{run}");
    };
    let width = |run: &str| {
        let text = std::fs::read_to_string(file(&format!("{run}.width"))).expect("its width");
        text.trim().parse::<u32>().expect("a count")
    };

    let first = start("first", "1-16");
    launched(&sample, "first");
    std::thread::sleep(Duration::from_millis(500));
    end("first", first);
    assert_eq!(width("first"), 16, "alone, a run gets every thread");

    let holder = start("holder", "16");
    launched(&sample, "holder");
    let pair = [start("left", "1-16"), start("right", "1-16")];
    let deadline = Instant::now() + PATIENCE;
    while sample.queue_entries("tickets").count() < 2 {
        assert!(Instant::now() < deadline, "both runs wait");
        std::thread::sleep(Duration::from_millis(10));
    }
    end("holder", holder);
    for run in ["left", "right"] {
        launched(&sample, run);
    }
    let [left, right] = pair;
    end("left", left);
    end("right", right);
    assert_eq!((width("left"), width("right")), (8, 8));
}

#[test]
fn a_run_reserve_report_includes_a_live_peers_protection() {
    let s = crate::common::Sample::new();
    s.write(
        "fastgate.toml",
        &crate::common::bounded("[target.a]\nrunner='command'\ncommand=['true']\njunit=false\n"),
    );
    let _peer = ordinary_peer(&s);
    let log = s.home.path().join("fastgate/logs/now/run.log");
    let (doc, out) = s.json_env(
        &[
            "run",
            "a",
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
        crate::common::write_project(s.dir.path().join("fastgate.toml"), GROW).unwrap();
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
        let run = s
            .command()
            .env(FIXED.0, FIXED.1)
            .env("FG_TEST_THREAD_MEMORY_MIB", per_thread)
            .args(["run", "--no-cache", "--json", "first", "second"])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let started = wait_for_first(ready);
        drop(peer);
        let output = run.wait_with_output().unwrap();
        let doc = crate::common::stdout(&output);
        assert!(
            started && output.status.success(),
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

fn wait_for_first(ready: std::fs::File) -> bool {
    use rustix::event::{PollFd, PollFlags, poll};
    let limit = PATIENCE.try_into().unwrap();
    poll(&mut [PollFd::new(&ready, PollFlags::IN)], Some(&limit)).unwrap() == 1
}

const GROW: &str = r#"
[target.first]
runner = "command"
parallel = false
command = ["sh", "-ec", "echo ready > ready; read ok < gate"]
timeout = "10s"

[target.second]
runner = "command"
parallel = true
command = ["sh", "-ec", 'echo "$FASTGATE_LEASE_THREADS" > width; echo ok > gate']
timeout = "10s"
"#;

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
    let s = crate::runners::rust_pool::workspace(
        "[target.app]\nrunner = 'rust'\npackages = ['app']\n\n[target.other]\nrunner = 'command'\ncommand = ['true']\n",
        &[("app", &cases)],
    );
    let global = s.home.path().join("fastgate/fastgate.toml");
    std::fs::write(global, super::GLOBAL).expect("global config");
    let peer = ["queue", "exec", "--run", "peer", "--threads", "15"];
    let hold = super::held::hold_script();
    let held = ["--memory", "128MiB", "--", "/bin/bash", "-c", &hold];
    let peer = Bg::held(&s, &[&peer[..], &held].concat(), &[FIXED]);
    let run = s
        .command()
        .env(FIXED.0, FIXED.1)
        .env(crate::common::LIGHT_JOBS.0, first)
        .env("FG_TEST_THREAD_MEMORY_MIB", each)
        .envs(crate::common::fixture::tool_homes())
        .args(["run", "app", "other", "--no-cache", "--json"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let marks = s.dir.path().join("case-marks");
    let deadline = Instant::now() + 3 * PATIENCE;
    while !marks.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let began = marks.exists();
    drop(peer);
    let output = run.wait_with_output().unwrap();
    let doc = crate::common::stdout(&output);
    let errors = crate::common::stderr(&output);
    assert!(began && output.status.success(), "{doc}\n{errors}");
    for mark in ["c0", "c1", "c2", "d0", "d1"] {
        assert!(marks.join(mark).exists(), "{mark} did not run: {doc}");
    }
}
