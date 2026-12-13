//! What `?` says of the selected target, and the page's own words.

use super::rows::Row;
use crate::cx::Cx;
use crate::fmt::{self, count};
use crate::model::speed::Change;
use crate::model::sum::{Ratio, Sum};
use crate::model::totals::{Totals, target_threads};
use crate::say::during;

pub(super) const ABOUT: &str = "How long each target takes as a whole, and whether that changed. \
    Only passes of the whole target count: a run of some tests, or one that failed, says nothing \
    about its time.";

pub(super) const WORDS: &[(&str, &str)] = &[
    ("Usual", "The middle run: half of them are faster."),
    (
        "Slow runs",
        "19 runs in 20 are faster than this. With fewer than 20 runs it is the slowest one.",
    ),
    (
        "7 days",
        "One sign for each day, today at the right. `▄` is the usual time before, and each step \
         up or down is 10%. `·` is a day without a whole run.",
    ),
    (
        "Against",
        "The usual time against the one before. Under 5% it is about the same. A change under 1 \
         second is named and gets no mark, because two runs of the same code can differ by that \
         much.",
    ),
    (
        "Built, tested",
        "What the time of its runs went to. The thin line is the rest, such as waiting for a \
         lock. A plain command does not say when it builds, so all of it counts as tested.",
    ),
    (
        "Usual run",
        "The middle of all runs together, whatever they ran. With more small runs it falls, and no \
         target got faster by that.",
    ),
    (
        "A shared build",
        "When one build serves several targets, it counts for the target that built. So building \
         can move without a change of the target itself.",
    ),
    (
        "Build, test",
        "Of all runs together, without the time in the line. Runs that you stopped are left out.",
    ),
    (
        "Threads",
        "The processor time of its runs divided by the time they took.",
    ),
    (
        "Tests not repeated",
        "How long the reused targets took when they last ran. Targets run side by side, so a run \
         of several targets gets shorter by less. `Saved` has it for each target.",
    ),
];

pub(super) fn explain(cx: &Cx<'_>, row: &Row) -> Vec<(String, String)> {
    let s = &row.speed;
    let range = cx.scope.range;
    let mut said: Vec<(&str, String)> = Vec::new();
    match s.usual {
        None => said.push(("Usual", too_few(cx, row))),
        Some(_) => {
            let runs = count(s.whole_runs as u64, "whole run", "whole runs");
            said.push(("Usual", format!("The middle of {runs} {}.", during(range))));
            if s.whole_runs < 20 {
                let text = "The slowest of them, because there are fewer than 20.";
                said.push(("Slow runs", text.into()));
            }
        }
    }
    if s.change == Change::Unknown && s.usual.is_some() {
        let before = range.before_name();
        let began = cx.commands().ok().and_then(|c| c.oldest_ms);
        let began = began.and_then(|ms| cx.facts.time.date(ms));
        let began = began.map(|d| format!(" fastgate counts since {d}."));
        let text = match (s.totals_before.runs, row.before_counted) {
            (0, true) => format!("It did not run {before}."),
            (0, false) => format!("No run of it was counted {before}."),
            (_, true) => format!("It passed as a whole fewer than 3 times {before}."),
            (_, false) => format!("Fewer than 3 of its whole passes were counted {before}."),
        };
        said.push(("Against", text + &began.unwrap_or_default()));
    }
    if s.before.is_none() && s.week.iter().any(Option::is_some) {
        let text = "Nothing before to compare with, so `▄` is the middle of these days.";
        said.push(("7 days", text.into()));
    }
    said.extend(missing(row));
    let said = said.into_iter();
    said.map(|(name, text)| (name.to_owned(), text)).collect()
}

/// Every sum of the row that misses some of its runs.
fn missing(row: &Row) -> Vec<(&'static str, String)> {
    let t = &row.speed.totals;
    let mut said = Vec::new();
    let of = |n: u64| format!("{} of its {}", fmt::number(n), count(t.runs, "run", "runs"));
    // With nothing measured the page says unknown, which is no floor.
    let floor = |sum: &Sum| if sum.unknown() { "" } else { "At least. " };
    if row.is_test() && t.build_ms.missing > 0 {
        let n = of(t.build_ms.missing);
        let bar = match t.build_ms.unknown() {
            true => "",
            false => " The bar is the split of the others.",
        };
        let text = format!("{n} did not say how their time split.{bar}");
        said.push(("Built, tested", text));
    }
    if row.is_test() && t.runs > 0 {
        said.extend(threads(t, of(t.cpu_ms.missing)));
    }
    if t.saved_ms.missing > 0 {
        let n = count(t.saved_ms.missing, "reused pass", "reused passes");
        let floor = floor(&t.saved_ms);
        let text = format!("{floor}The run that earned {n} is no longer kept.");
        said.push(("Saved", text));
    }
    if t.written.missing > 0 {
        let (floor, n) = (floor(&t.written), of(t.written.missing));
        said.push((
            "Wrote a run",
            format!("{floor}What {n} wrote was not measured."),
        ));
    }
    said
}

/// `unmeasured`: how many of its runs, in words.
fn threads(t: &Totals, unmeasured: String) -> Option<(&'static str, String)> {
    let text = match target_threads(t) {
        Ratio::Exact(_) => return None,
        _ if t.cpu_ms.missing == 0 => {
            "At least. Part of its runs did not keep the time they were measured over.".into()
        }
        _ => format!("The processor time of {unmeasured} was not measured."),
    };
    Some(("Threads", text))
}

/// Why it has no usual time.
fn too_few(cx: &Cx<'_>, row: &Row) -> String {
    let (s, during) = (&row.speed, during(cx.scope.range));
    match (s.totals.runs, s.whole_runs) {
        (0, _) => format!("Every pass {during} was reused, so it did not run."),
        (_, 0) => format!("No run of the whole target passed {during}, so none has a usual time."),
        (_, n) => {
            let times = count(n as u64, "time", "times");
            format!("It passed as a whole {times} {during}. A usual time needs 3 such runs.")
        }
    }
}
