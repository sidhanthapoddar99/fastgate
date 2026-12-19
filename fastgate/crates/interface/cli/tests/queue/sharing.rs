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
