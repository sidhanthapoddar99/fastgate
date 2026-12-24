//! What the tests of a run came to: a row for each count that is not zero, and under the mouse
//! what the counts include.

use super::{Maker, Row};
use crate::fmt;
use crate::model::spent;
use crate::pages::opened::fault;
use crate::pages::said::Tip;
use crate::say;
use fastgate_status::{CaseCounts, CommandRun, TargetCost};

/// The tests of the targets that ran, each kind summed over them.
struct Counts<'a> {
    failed: u64,
    passed: u64,
    skipped: u64,
    not_run: u64,
    /// Tests that two targets judged, so they count twice.
    twice: u64,
    /// The targets with tests that recorded no count of them.
    uncounted: Vec<&'a str>,
}

impl<'a> Counts<'a> {
    fn of(run: &'a CommandRun) -> Self {
        let counted = || run.targets.iter().filter_map(|t| t.cases.as_ref());
        let sum = |of: fn(&CaseCounts) -> u32| counted().map(|c| u64::from(of(c))).sum();
        let tests = |t: &&TargetCost| t.kind == "test" && t.cases.is_none() && spent::started(t);
        let uncounted = run.targets.iter().filter(tests);
        Self {
            failed: fault::tests_failed(run).0,
            passed: sum(|c| c.passed),
            skipped: sum(|c| c.skipped),
            not_run: sum(|c| c.not_run),
            twice: sum(|c| c.overlap.unwrap_or(0)),
            uncounted: uncounted.map(|t| t.target.as_str()).collect(),
        }
    }

    fn all(&self) -> u64 {
        self.failed + self.passed + self.skipped + self.not_run
    }

    fn tip(&self, reused: usize) -> Tip {
        let tests = |n| fmt::count(n, "test", "tests");
        let of_reused = |n| {
            let targets = fmt::count(n, "reused target", "reused targets");
            format!("the tests of {targets}, which did not run again")
        };
        let twice = (self.twice > 0).then(|| {
            let ran = tests(self.twice);
            format!("{ran} ran in two targets and count twice")
        });
        Tip::new("The tests of this run")
            .fact(
                "In all",
                format!("{} in the targets that ran", tests(self.all())),
            )
            .maybe("Overlap", twice)
            .maybe("Left out", (reused > 0).then(|| of_reused(reused as u64)))
            .maybe("Unknown", self.unknown())
    }

    fn unknown(&self) -> Option<String> {
        let names = say::list(&self.uncounted);
        (!names.is_empty()).then(|| format!("the tests of {names}"))
    }
}

impl Maker<'_> {
    /// The counts, then the targets that are in none of them.
    pub(super) fn counts(&self) -> Vec<Row> {
        let run = self.run;
        let counts = Counts::of(run);
        let tests = |n: u64| (n > 0).then(|| fmt::count(n, "test", "tests"));
        let late = never_started(run);
        let not_run = match (tests(counts.not_run), late.is_empty()) {
            (tests, true) => tests,
            (tests, false) => {
                let targets = fmt::count(late.len() as u64, "target", "targets");
                let targets = format!("{targets}: {}", say::list(&late));
                Some(tests.map_or(targets.clone(), |tests| format!("{tests}, and {targets}")))
            }
        };
        let mut rows = Vec::new();
        let mut row = |name, said: Option<String>| {
            rows.extend(said.map(|said| Row {
                tip: (counts.all() > 0).then(|| counts.tip(run.reused.len())),
                ..self.text(name, &said)
            }));
        };
        row("Failed", tests(counts.failed));
        row("Passed", tests(counts.passed));
        row("Skipped", tests(counts.skipped));
        row("Not run", not_run);
        // Without any count there is nothing that these are missing from.
        row("Not counted", counts.unknown().filter(|_| counts.all() > 0));
        let reused = run.reused.len() as u64;
        let reused = (reused > 0).then(|| fmt::count(reused, "target", "targets"));
        row("Reused", reused);
        rows
    }
}

/// The targets that were still to come when the run ended. One that has a failure of its own
/// could not run, which is said apart.
fn never_started(run: &CommandRun) -> Vec<&str> {
    let own = |t: &&TargetCost| run.failures.iter().all(|f| f.target != t.target);
    let late = run.targets.iter().filter(|t| !spent::started(t));
    late.filter(own).map(|t| t.target.as_str()).collect()
}
