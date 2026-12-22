//! Suites that start together share the machine's threads once an earlier run has measured them.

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
    for (per_thread, expected) in [("256", "1"), ("0", "3")] {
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
            expected,
            "{doc}"
        );
    }
}

/// Sixteen fixture CPUs, four of them kept free, and fourteen targets of one thread. Alone, a run
/// that may borrow holds all of them at once. Another run gets in once four ended, not when the
/// run ends.
#[test]
fn a_lone_run_borrows_the_reserve_and_lets_another_run_in_before_it_ends() {
    if crate::common::guard_off() {
        return;
    }
    let names: Vec<String> = (1..=14).map(|at| format!("t{at}")).collect();
    for (idle_cores, at_once) in [("keep", 12), ("lend", 14)] {
        let s = sample();
        let file = |name: &str| s.dir.path().join(name);
        let global = s.home.path().join("fastgate/fastgate.toml");
        let machine = format!("cpu = \"4\"\nidle-cores = \"{idle_cores}\"");
        let text = std::fs::read_to_string(&global).unwrap();
        std::fs::write(&global, text.replace("cpu = \"0\"", &machine)).unwrap();
        crate::common::write_project(file("fastgate.toml"), held_targets(&names)).unwrap();
        let on = || {
            let on = names
                .iter()
                .filter(|name| file(&format!("{name}.on")).exists());
            on.count()
        };
        let end = |name: &String| std::fs::write(file(&format!("{name}.end")), "").unwrap();
        let run = s
            .command()
            .env(FIXED.0, FIXED.1)
            .args(["run", "--no-cache", "--json"])
            .args(&names)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let started = Instant::now() + PATIENCE;
        while on() < at_once && Instant::now() < started {
            std::thread::sleep(Duration::from_millis(10));
        }
        // One more would start now, if the run were wider.
        std::thread::sleep(Duration::from_millis(300));
        let held = on();
        if idle_cores == "lend" {
            let args = ["queue", "exec", "--run", "peer", "--threads", "1-16"];
            let work = ["--memory", "64MiB", "--", "true"];
            let null = std::process::Stdio::null();
            let mut peer = Bg::spawn(&s, &[&args[..], &work].concat(), &[FIXED], null, None);
            while s.queue_entries("tickets").count() == 0 && Instant::now() < started {
                std::thread::sleep(Duration::from_millis(10));
            }
            names[..4].iter().for_each(end);
            assert_eq!(peer.ends(PATIENCE), Some(0), "the peer ran beside the rest");
        }
        names.iter().for_each(end);
        let output = run.wait_with_output().unwrap();
        let doc = crate::common::stdout(&output);
        assert_eq!(held, at_once, "{idle_cores}: {doc}");
        assert!(output.status.success(), "{doc}");
    }
}

/// A target of one thread for each name, which says that it runs and waits for its end file.
fn held_targets(names: &[String]) -> String {
    let target = |name: &String| {
        format!(
            "[target.{name}]\nrunner = \"command\"\nthreads = 1\ntimeout = \"60s\"\ncommand = \
             [\"sh\", \"-ec\", \"touch {name}.on; until [ -e {name}.end ]; do sleep 0.02; done\"]\n"
        )
    };
    names.iter().map(target).collect()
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
threads = 1
command = ["sh", "-ec", "echo ready > ready; read ok < gate"]
timeout = "10s"

[target.second]
runner = "command"
threads = 3
command = ["sh", "-ec", 'echo "$FASTGATE_LEASE_THREADS" > width; echo ok > gate']
timeout = "10s"
"#;
