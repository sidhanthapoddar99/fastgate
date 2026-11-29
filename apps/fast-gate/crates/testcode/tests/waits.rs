//! The wait rules: fixed sleeps and assertions that real time passed, per language, with the
//! waits a fake clock already makes free left unreported.

use fast_gate_testcode::{Lang, Policy, Wait, check_file};

fn waits(path: &str, src: &str) -> Vec<Wait> {
    let lang = Lang::of(path).expect("a language");
    check_file(path, lang, src, &Policy::default())
        .expect("parsed")
        .waits
}

/// (rule, call, millis, faked) of each wait.
fn summary(path: &str, src: &str) -> Vec<(String, String, Option<f64>, bool)> {
    waits(path, src)
        .into_iter()
        .map(|w| (w.rule.id().to_owned(), w.call, w.millis, w.faked))
        .collect()
}

fn reported(path: &str, src: &str) -> Vec<String> {
    let lang = Lang::of(path).expect("a language");
    let checked = check_file(path, lang, src, &Policy::default()).expect("parsed");
    checked
        .findings
        .into_iter()
        .filter_map(|f| f.rule)
        .collect()
}

fn row(
    rule: &str,
    call: &str,
    ms: Option<f64>,
    faked: bool,
) -> (String, String, Option<f64>, bool) {
    (rule.to_owned(), call.to_owned(), ms, faked)
}

const RUST: &str = r#"
use std::time::{Duration, Instant};

#[tokio::test]
#[ignore = "the real 85-second timeout"]
async fn the_outer_deadline_interrupts_work() {
    let started = Instant::now();
    sql("BEGIN PERFORM pg_sleep(95); END").await;
    assert!(started.elapsed() >= Duration::from_secs(84));
    assert!(started.elapsed() < Duration::from_secs(120));
}

#[test]
fn polls_a_worker() {
    std::thread::sleep(Duration::from_millis(250));
    std::thread::sleep(Duration::ZERO);
    std::thread::sleep(POLL);
}

#[tokio::test(start_paused = true)]
async fn retries_on_a_paused_clock() {
    tokio::time::sleep(Duration::from_secs(30)).await;
}

#[tokio::test]
async fn races_a_timer() {
    tokio::select! { _ = tokio::time::sleep(Duration::from_secs(5)) => {} }
    let timer = tokio::time::sleep(Duration::from_secs(5));
    tokio::spawn(async move { tokio::time::sleep(Duration::from_millis(5 * 60 * 1000)).await; });
}
"#;

#[test]
fn rust_finds_fixed_sleeps_and_real_deadlines_but_not_timer_futures() {
    let path = "tests/deadline.rs";
    assert_eq!(
        summary(path, RUST),
        [
            row("test-sleep", "pg_sleep", Some(95_000.0), false),
            row(
                "test-real-clock",
                "assert!(.. elapsed() >= ..)",
                Some(84_000.0),
                false
            ),
            row("test-sleep", "std::thread::sleep", Some(250.0), false),
            row("test-sleep", "std::thread::sleep", None, false),
            row("test-sleep", "tokio::time::sleep", Some(30_000.0), true),
            row("test-sleep", "tokio::time::sleep", Some(300_000.0), false),
        ]
    );
    let all = waits(path, RUST);
    assert!(all[5].in_callback && !all[2].in_callback);
    assert_eq!(
        all[1].test.as_deref(),
        Some("the_outer_deadline_interrupts_work")
    );
    assert!(all[1].message().contains("at least 84 s of real time"));
    assert!(all[4].message().contains("start_paused = true"));
    assert_eq!(reported(path, RUST).len(), 5, "the paused sleep is free");
}

const PYTHON: &str = r#"
import asyncio, time

def test_waits_for_the_worker():
    time.sleep(0.25)
    started = time.monotonic()
    run()
    assert time.monotonic() - started >= 5

async def test_awaits():
    await asyncio.sleep(30)
    asyncio.sleep(1)

class TestRetry(unittest.TestCase):
    def test_backoff(self):
        # fast-gate: allow test-sleep -- the backoff itself is under test
        time.sleep(2)
        elapsed = time.perf_counter() - t0
        self.assertGreaterEqual(elapsed, 1.5)
"#;

#[test]
fn python_finds_sleeps_and_elapsed_assertions() {
    let path = "tests/test_retry.py";
    assert_eq!(
        summary(path, PYTHON),
        [
            row("test-sleep", "time.sleep", Some(250.0), false),
            row(
                "test-real-clock",
                "assert elapsed >= ..",
                Some(5000.0),
                false
            ),
            row("test-sleep", "asyncio.sleep", Some(30_000.0), false),
            row("test-sleep", "time.sleep", Some(2000.0), false),
            row(
                "test-real-clock",
                "assertGreaterEqual elapsed >= ..",
                Some(1500.0),
                false
            ),
        ]
    );
    let rules = reported(path, PYTHON);
    assert_eq!(
        rules.iter().filter(|r| *r == "test-sleep").count(),
        2,
        "one sleep is allowed"
    );
    assert!(waits(path, PYTHON)[0].message().contains("freezegun"));
}

const BUN: &str = r#"
import { expect, jest, test } from "bun:test";

const hang = () => Bun.sleep(30000);

test("waits for the flush", async () => {
  await new Promise((resolve) => setTimeout(resolve, 50));
  await Bun.sleep(20);
  await sleep(0);
  setTimeout(() => {}, 0);
  const started = Date.now();
  expect(Date.now() - started).toBeGreaterThanOrEqual(1000);
  expect(Date.now() - started).toBeLessThan(5000);
  run(() => Bun.sleep(10));
  const watchdog = setTimeout(() => child.kill(), 10_000);
  clearTimeout(watchdog);
});
"#;

#[test]
fn javascript_finds_timers_and_sleeps_and_says_which_fake_to_use() {
    let path = "src/flush.test.ts";
    assert_eq!(
        summary(path, BUN),
        [
            row("test-sleep", "Bun.sleep", Some(30_000.0), false),
            row("test-sleep", "setTimeout", Some(50.0), false),
            row("test-sleep", "Bun.sleep", Some(20.0), false),
            row(
                "test-real-clock",
                "expect(..).toBeGreaterThanOrEqual",
                Some(1000.0),
                false
            ),
            row("test-sleep", "Bun.sleep", Some(10.0), false),
        ]
    );
    let all = waits(path, BUN);
    assert_eq!(all[0].test, None, "a helper outside any test");
    assert!(all[0].in_callback, "the helper's own arrow function");
    assert!(!all[1].in_callback, "a Promise's executor is awaited");
    assert!(all[4].in_callback);
    assert!(
        all[1]
            .message()
            .contains("`jest.useFakeTimers()` from `bun:test`")
    );
}

#[test]
fn fake_timers_make_set_timeout_free_but_not_bun_sleep() {
    let src = "import { test, vi } from \"vitest\";\nvi.useFakeTimers();\n\
               test(\"t\", async () => {\n  await delay(380);\n  setTimeout(tick, 100);\n  await Bun.sleep(5);\n});\n";
    let path = "src/tick.test.ts";
    assert_eq!(
        summary(path, src),
        [
            row("test-sleep", "delay", Some(380.0), true),
            row("test-sleep", "setTimeout", Some(100.0), true),
            row("test-sleep", "Bun.sleep", Some(5.0), false),
        ]
    );
    assert_eq!(reported(path, src), ["test-sleep"]);
}

#[test]
fn a_rust_sleep_outside_test_code_is_not_read() {
    let src = "fn retry() { std::thread::sleep(Duration::from_secs(1)); }\n\
               #[cfg(test)]\nmod tests {\n    fn settle() { std::thread::sleep(Duration::from_millis(5)); }\n                   fn serve() { on(move || async move { tokio::time::sleep(Duration::from_secs(3600)).await }); }\n}\n";
    assert_eq!(
        summary("src/retry.rs", src),
        [
            row("test-sleep", "std::thread::sleep", Some(5.0), false),
            row("test-sleep", "tokio::time::sleep", Some(3_600_000.0), false),
        ]
    );
    let helpers = waits("src/retry.rs", src);
    assert!(!helpers[0].in_callback && helpers[1].in_callback);
}
