//! A run that stayed on few threads while its tests waited for one and the computer had room for more.

use super::spans::{Span, joined, length, of_stage, shared};
use super::{Found, Kind, Measured};
use fastgate_analytics::commands::is_test;
use fastgate_base::format::{bytes, duration};
use fastgate_base::widths::FewThreads;

/// A shorter time is not worth a report.
const LONG_MS: f64 = 60_000.0;

/// The part of the time with tests above which it is most of it: a half.
const PART: f64 = 0.5;

/// The looks that the run noted hold every reason but fastgate's own count out. What is left to
/// judge here is how long that was.
pub(super) fn kept(of: &Measured<'_>) -> Option<Found> {
    let (stages, lead_ms) = of.stages?;
    let few = &of.widths.filter(|widths| widths.left_out == 0)?.few_threads;
    let whole_ms = of.whole.as_secs_f64() * 1000.0;
    let tests = stages.iter().filter(|stage| is_test(&stage.name));
    let tests = tests.map(|stage| of_stage(stage, (lead_ms, whole_ms)));
    let tests = joined(tests.collect());
    let times = joined(few.iter().map(span).collect());
    let (ms, testing) = (shared(&times, &tests), length(&tests));
    let longest = few.iter().max_by(|a, b| took(a).total_cmp(&took(b)))?;
    (ms >= LONG_MS && ms > testing * PART).then(|| found(of.command, longest, (ms, testing)))
}

fn span(few: &FewThreads) -> Span {
    (few.from_ms as f64, few.until_ms as f64)
}

fn took(few: &FewThreads) -> f64 {
    length(&[span(few)])
}

fn found(command: &str, longest: &FewThreads, (ms, testing): (f64, f64)) -> Found {
    let time = |ms: f64| duration(ms as u64);
    let title = format!(
        "A {command} had {} of {} threads for {} although cores and memory for more were free",
        longest.threads,
        longest.most,
        time(ms)
    );
    let happened = format!(
        "{title}. Checks or tests that were ready waited for a thread all that time, which is most \
         of the {} in which its tests ran. At a look {:.0} cores were idle and {} of memory was \
         free, and one of its tests used {}. No limit of the user, no other run and no busy \
         program beside it kept it from more.",
        time(testing),
        longest.idle.number(),
        bytes(longest.free_bytes),
        bytes(longest.test_bytes),
    );
    Found {
        kind: Kind::FewThreads,
        title,
        happened,
    }
}
