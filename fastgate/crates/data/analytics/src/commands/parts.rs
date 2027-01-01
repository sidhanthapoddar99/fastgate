//! Splits a command's whole time into parts that add up to it.

use std::time::Duration;

/// Where a command's whole time went.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Parts {
    /// For a build folder, and then in the machine's queue.
    pub waited: Duration,
    /// Choosing targets, checking for reuse and starting workers.
    pub ready: Duration,
    pub built: Duration,
    pub tested: Duration,
    /// From the last build or test to the verdict.
    pub finished: Duration,
}

impl Parts {
    pub fn total(&self) -> Duration {
        self.waited + self.ready + self.built + self.tested + self.finished
    }
}

/// One timed stage, in milliseconds from the command's start.
#[derive(Debug, Clone, Copy)]
pub struct Span<'a> {
    pub name: &'a str,
    pub start_ms: f64,
    pub end_ms: f64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Waited,
    Built,
    Tested,
}

/// The stage in which a run waits for a free one of the build folders that the project's checkouts
/// share. It is over before the run joins the queue.
pub const LANE_WAIT: &str = "lane_wait";

/// The stages that count as a part of the run, by the names the runners give them. A runner whose
/// stage is missing here has no bar in a run's time line.
fn kind(name: &str) -> Option<Kind> {
    match name {
        LANE_WAIT | "queue_admission" => Some(Kind::Waited),
        "build_compile_link" | "cmake_build" => Some(Kind::Built),
        "test_discover" | "test_run" | "doctest" | "go_test" | "pytest" | "web_test" | "ctest"
        | "dotnet_test" | "command_run" | "check_run" => Some(Kind::Tested),
        _ => None,
    }
}

/// Whether tests or checks run in the stage `name`.
pub fn is_test(name: &str) -> bool {
    matches!(kind(name), Some(Kind::Tested))
}

/// Counts each moment of `whole` once. Targets overlap, so a moment is a build while any target
/// builds, because the build is what the run cannot end without, then a test while any tests, then
/// a wait. The rest is getting ready up to the last of those, and finishing after it.
pub fn split(spans: &[Span<'_>], whole: Duration) -> Parts {
    let end = micros(whole);
    let at = |ms: f64| ((ms.max(0.0) * 1000.0).round() as u64).min(end);
    let timed: Vec<(Kind, u64, u64)> = spans
        .iter()
        .filter_map(|s| Some((kind(s.name)?, at(s.start_ms), at(s.end_ms))))
        .filter(|(_, from, to)| from < to)
        .collect();
    let mut edges: Vec<u64> = timed.iter().flat_map(|&(_, a, b)| [a, b]).collect();
    edges.extend([0, end]);
    edges.sort_unstable();
    edges.dedup();
    let last = timed.iter().map(|&(_, _, to)| to).max().unwrap_or(0);
    let mut parts = [0_u64; 5];
    for pair in edges.windows(2) {
        let (from, to) = (pair[0], pair[1]);
        let has = |kind| {
            timed
                .iter()
                .any(|&(k, a, b)| k == kind && a <= from && to <= b)
        };
        let part = if has(Kind::Built) {
            2
        } else if has(Kind::Tested) {
            3
        } else if has(Kind::Waited) {
            0
        } else if from < last || last == 0 {
            1
        } else {
            4
        };
        parts[part] += to - from;
    }
    // What is below a microsecond goes to the part that ends the run, so the sum stays exact.
    let rest = whole.saturating_sub(Duration::from_micros(parts.iter().sum()));
    let [waited, ready, built, tested, finished] = parts.map(Duration::from_micros);
    Parts {
        waited,
        ready,
        built,
        tested,
        finished: finished + rest,
    }
}

/// When the first wait, build or test of `spans` began and the last ended. `None` without one.
pub fn extent(spans: &[Span<'_>]) -> Option<(Duration, Duration)> {
    let timed = || spans.iter().filter(|s| kind(s.name).is_some());
    let from = timed().map(|s| s.start_ms).min_by(f64::total_cmp)?;
    let to = timed().map(|s| s.end_ms).max_by(f64::total_cmp)?;
    let at = |ms: f64| Duration::from_secs_f64(ms.max(0.0) / 1000.0);
    Some((at(from), at(to)))
}

/// How long the stage `name` took, all of its times together. `None` when the run had no such one.
pub fn spent_in(spans: &[Span<'_>], name: &str) -> Option<Duration> {
    let took = |s: &Span<'_>| Duration::from_secs_f64((s.end_ms - s.start_ms).max(0.0) / 1000.0);
    let of = spans.iter().filter(|s| s.name == name);
    of.map(took).reduce(|a, b| a + b)
}

fn micros(d: Duration) -> u64 {
    u64::try_from(d.as_micros()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(name: &str, start_ms: f64, end_ms: f64) -> Span<'_> {
        Span {
            name,
            start_ms,
            end_ms,
        }
    }

    fn ms(parts: Parts) -> [u128; 5] {
        [
            parts.waited,
            parts.ready,
            parts.built,
            parts.tested,
            parts.finished,
        ]
        .map(|d| d.as_millis())
    }

    #[test]
    fn overlapping_targets_count_each_moment_once_and_the_parts_add_up() {
        let spans = [
            span("cli_parse", 0.0, 3.0),
            span("queue_admission", 5.0, 25.0),
            // `api` builds 30..140 and tests 140..200; `web` builds 30..50 and tests 50..80.
            span("build_compile_link", 30.0, 140.0),
            span("build_compile_link", 30.0, 50.0),
            span("test_run", 50.0, 80.0),
            span("test_run", 140.0, 200.0),
        ];
        let whole = Duration::from_nanos(206_000_700);
        let parts = split(&spans, whole);
        assert_eq!(ms(parts), [20, 10, 110, 60, 6]);
        assert_eq!(parts.total(), whole);
    }

    #[test]
    fn the_wait_for_a_build_folder_is_a_wait_and_is_known_apart() {
        let spans = [
            span(LANE_WAIT, 5.0, 45.0),
            span("queue_admission", 45.0, 50.0),
            span("test_run", 50.0, 60.0),
        ];
        assert_eq!(
            ms(split(&spans, Duration::from_millis(60))),
            [45, 5, 0, 10, 0]
        );
        let spent = |name| spent_in(&spans, name);
        assert_eq!(spent(LANE_WAIT), Some(Duration::from_millis(40)));
        assert_eq!(spent("pytest"), None, "never 0");
    }

    #[test]
    fn every_runners_stage_is_a_part_of_the_run() {
        let tested = [
            "test_run",
            "go_test",
            "pytest",
            "web_test",
            "ctest",
            "dotnet_test",
            "command_run",
        ];
        let whole = Duration::from_millis(100);
        for name in tested {
            let spans = [span("cmake_build", 10.0, 30.0), span(name, 30.0, 90.0)];
            assert_eq!(ms(split(&spans, whole)), [0, 10, 20, 60, 10], "{name}");
            assert!(extent(&spans[1..]).is_some(), "{name} has no bar");
        }
    }

    #[test]
    fn a_run_that_never_built_or_tested_only_got_ready() {
        let whole = Duration::from_millis(40);
        assert_eq!(ms(split(&[], whole)), [0, 40, 0, 0, 0]);
    }

    #[test]
    fn a_span_past_the_verdict_never_makes_a_part_longer_than_the_whole() {
        let whole = Duration::from_millis(100);
        let spans = [span("test_run", 90.0, 400.0), span("test_run", 50.0, 40.0)];
        assert_eq!(ms(split(&spans, whole)), [0, 90, 0, 10, 0]);
    }
}
