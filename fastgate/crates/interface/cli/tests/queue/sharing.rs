//! Suites that start together share the machine's threads once an earlier run has measured them.

use super::{Bg, launched, sample};
use std::time::{Duration, Instant};

const FIXED: (&str, &str) = ("FG_TEST_FIXED_QUEUE_CAPACITY", "1");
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
