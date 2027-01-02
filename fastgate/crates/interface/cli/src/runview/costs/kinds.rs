//! The kinds of check that a run of several takes beside its tests: lint, typecheck and check, each
//! counted as one target. And each thing that a run worked on, as its report lists it.

use super::targets::to_ram;
use super::{Stages, rows};
use crate::selection::step::Step;
use fastgate_analytics::commands::{Busy, Held, Phases, TargetCost, Waits};
use fastgate_analytics::outcome;
use serde_json::Value;
use std::time::Duration;

/// What a kind beside the tests came to.
#[derive(Clone, Copy)]
pub(super) struct Kind<'a> {
    doc: &'a Value,
    entry: &'a Value,
    /// Its name in the store.
    pub(super) name: &'static str,
    word: &'static str,
    /// `passed`, `failed` or `not_run`.
    pub(super) status: &'static str,
    elapsed: Duration,
}

/// Whether the run gave its kinds a time. Otherwise the test runner did all of it, and every check
/// counts as a target of its own.
fn timed(doc: &Value) -> bool {
    rows(doc, "kinds").any(|kind| kind["elapsed_ms"].is_u64())
}

/// The targets that are tests, and all of them in a run of the test runner alone.
pub(super) fn tests(doc: &Value) -> impl Iterator<Item = &Value> {
    of_kind(doc, "targets", Step::Test.word())
}

/// The kinds that count their CPU time together with their commands. Their individual
/// target rows must not count a second time.
pub(crate) fn charged_kinds(doc: &Value) -> impl Iterator<Item = &Value> {
    beside(doc).map(|kind| kind.entry)
}

/// The errors that the tests gave.
pub(super) fn errors_of_tests(doc: &Value) -> impl Iterator<Item = &Value> {
    of_kind(doc, "diagnostics", Step::Test.word()).filter(|said| said["severity"] == "error")
}

fn of_kind<'a>(
    doc: &'a Value,
    list: &str,
    word: &'static str,
) -> impl Iterator<Item = &'a Value> + use<'a> {
    let all = !timed(doc);
    rows(doc, list).filter(move |row| all || row["kind"] == word)
}

/// The kinds beside the tests that did something.
pub(super) fn beside(doc: &Value) -> impl Iterator<Item = Kind<'_>> {
    rows(doc, "kinds").filter_map(move |entry| {
        let step = Step::of_word(entry["name"].as_str()?)?;
        let status = match entry["status"].as_str()? {
            "passed" => outcome::PASSED,
            "failed" => outcome::FAILED,
            "could_not_run" | "interrupted" => outcome::NOT_RUN,
            _ => return None,
        };
        let elapsed = Duration::from_millis(entry["elapsed_ms"].as_u64()?);
        (step != Step::Test).then_some(Kind {
            doc,
            entry,
            name: step.name(),
            word: step.word(),
            status,
            elapsed,
        })
    })
}

impl<'a> Kind<'a> {
    pub(super) fn targets(self) -> impl Iterator<Item = &'a Value> {
        of_kind(self.doc, "targets", self.word)
    }

    pub(super) fn errors(self) -> impl Iterator<Item = &'a Value> {
        let all = of_kind(self.doc, "diagnostics", self.word);
        all.filter(|said| said["severity"] == "error")
    }

    pub(super) fn cost(self, stages: &Stages) -> TargetCost {
        let writes = self.entry["write_bytes"].as_u64();
        TargetCost {
            kind: self.name.to_owned(),
            target: self.name.to_owned(),
            status: self.status.to_owned(),
            span: stages.extent(self.name),
            wall: self.elapsed,
            cases: None,
            writes: writes
                .map(|bytes| (bytes, "getrusage".to_owned()))
                .ok_or_else(|| "this system did not count what the step wrote".into()),
            cpu: self.entry["cpu_ms"]
                .as_u64()
                .map(|ms| Busy {
                    cpu: Duration::from_millis(ms),
                    waiting: None,
                })
                .ok_or_else(|| "this system did not count the step's processor time".into()),
            phases: Ok(Phases {
                test: Some(self.elapsed),
                ..Phases::default()
            }),
            waits: Waits::default(),
            held: Held::default(),
            why_ran: None,
            // The commands that the test runner ran for it can have a folder in RAM, its checkers
            // none.
            ram_bytes: self.targets().map(to_ram).sum(),
            ram_skipped: None,
            rebuilt: Vec::new(),
            rerun_cause: None,
            placement: None,
            peak_bytes: None,
            average_bytes: None,
            log: None,
        }
    }
}

/// The store's name for the kind of `row`, which is `test` for all that the test runner did alone.
pub(super) fn name_of(doc: &Value, row: &Value) -> &'static str {
    let step = row["kind"].as_str().and_then(Step::of_word);
    let step = step.filter(|_| timed(doc));
    step.unwrap_or(Step::Test).name()
}

/// The row of a report for a check or for a part of one.
#[derive(Clone, Copy)]
pub(super) struct Listed<'a> {
    /// Its kind's name in the store.
    pub(super) kind: &'static str,
    pub(super) target: &'a str,
    pub(super) part: Option<&'a str>,
    pub(super) row: &'a Value,
}

/// `whole` and what it has of parts. They stand for it, without those that a filter for one case
/// left out.
pub(super) fn listed<'a>(kind: &'static str, whole: &'a Value) -> Vec<Listed<'a>> {
    let Some(target) = whole["name"].as_str() else {
        return Vec::new();
    };
    let listed = |part, row| Listed {
        kind,
        target,
        part,
        row,
    };
    if rows(whole, "parts").next().is_none() {
        return vec![listed(None, whole)];
    }
    let parts = rows(whole, "parts").filter(|row| row["status"] != "filtered");
    parts.map(|row| listed(row["name"].as_str(), row)).collect()
}
