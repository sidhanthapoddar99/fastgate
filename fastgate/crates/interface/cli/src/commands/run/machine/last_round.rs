//! The last round of a run. A stored pass answered a target, and the rest of the run then changed a
//! file that the pass rests on, such as a program that another target builds. That pass is gone, and
//! the files stand still now, so the run starts the target once, at the end.
//!
//! It is an ordinary run of the same targets: each of the others is answered by the pass it just
//! stored. So one that stored none, a red one above all, leaves the run without its last round.

use super::{Ctx, Diagnostic, Failure, Outcome, again, output_fault};
use crate::frame::{emit, render};
use fastgate_diag::codes::run as code;
use fastgate_run::TargetStatus;
use fastgate_run::verdict_cache::Answered;
use serde_json::Value;
use std::collections::BTreeSet;

/// What a run left that ended without a result for the targets `moved`, and with a pass for every
/// other one.
struct First {
    moved: BTreeSet<String>,
    /// The rows of the targets that ran, and the steps before them.
    ran: Vec<Value>,
    steps: Vec<Value>,
}

impl First {
    /// `None` when anything else kept the run from ending green, and when no answer was taken back.
    fn of(document: &Value) -> Option<Self> {
        let list = |name: &str| document[name].as_array().cloned().unwrap_or_default();
        let mut errors = list("diagnostics");
        errors.retain(|said| said["severity"] == "error");
        let (passed, others): (Vec<_>, Vec<_>) = list("targets")
            .into_iter()
            .partition(|row| row["status"] == TargetStatus::Passed.name());
        let names = others.iter().filter_map(|row| row["name"].as_str());
        let moved: BTreeSet<_> = names.map(str::to_owned).collect();
        // Each of them has its error, and there is no other one.
        let waits = |row: &Value| row["status"] == TargetStatus::NotRun.name();
        let told = |name: &String| {
            let words = again::answered(name);
            errors.iter().any(|said| {
                let cause = said["cause"].as_str();
                said["code"] == code::REUSED_PASS_MOVED.id
                    && cause.is_some_and(|cause| cause.starts_with(&words))
            })
        };
        let only = !moved.is_empty() && moved.len() == errors.len() && moved.iter().all(told);
        (document["exit_code"] == 3 && others.iter().all(waits) && only).then_some(Self {
            moved,
            ran: passed
                .into_iter()
                .filter(|row| !crate::runview::reused::is(row))
                .collect(),
            steps: list("steps"),
        })
    }

    /// Shows in the last round's `document` what ran before it, where it only says that a pass
    /// answered.
    fn complete(self, document: &mut Value) {
        if let Some(rows) = document["targets"].as_array_mut() {
            for row in rows
                .iter_mut()
                .filter(|row| crate::runview::reused::is(row))
            {
                let ran = self.ran.iter().find(|ran| ran["name"] == row["name"]);
                if let Some(ran) = ran {
                    *row = ran.clone();
                }
            }
        }
        if let Some(steps) = document["steps"].as_array_mut() {
            steps.splice(0..0, self.steps);
        }
    }
}

/// The end of a run of `targets` that ended with `outcome`. When it could tell nothing of a target
/// alone because its answer was taken back, `again` runs what `look` finds no pass for.
pub(in crate::commands::run) fn after(
    ctx: &Ctx<'_>,
    outcome: Outcome,
    targets: &[String],
    look: impl FnOnce() -> Answered,
    again: impl FnOnce(Answered) -> Result<Outcome, Failure>,
) -> Result<Outcome, Failure> {
    let outcome = after_or(ctx, outcome, targets, look, |answered| {
        again(answered).map(Some)
    })?;
    Ok(outcome.expect("again always returns Some"))
}

/// As [`after`], letting `again` return `Ok(None)` to stop and ask the supervisor for a fresh
/// reservation (e.g., when a late-starting check needs a service not covered by the current lease).
pub(in crate::commands::run) fn after_or(
    ctx: &Ctx<'_>,
    outcome: Outcome,
    targets: &[String],
    look: impl FnOnce() -> Answered,
    again: impl FnOnce(Answered) -> Result<Option<Outcome>, Failure>,
) -> Result<Option<Outcome>, Failure> {
    if outcome.exit_code(ctx.json) != 3 {
        return Ok(Some(outcome));
    }
    let printed = emit::result(ctx.json, &ctx.path[0], Ok(outcome));
    let Some(first) = First::of(&document(ctx, &printed)?) else {
        return Ok(Some(Outcome::supervised(printed)));
    };
    let answered = look();
    let left = answered.left(targets);
    if left.is_empty() || !left.iter().all(|name| first.moved.contains(name)) {
        return Ok(Some(Outcome::supervised(printed)));
    }
    let Some(last) = again(answered)? else {
        return Ok(None);
    };
    ended(ctx, last, &left, |document| first.complete(document)).map(Some)
}

/// The `outcome` of the last round, which started `left` once more, with what `complete` adds.
pub(in crate::commands::run) fn ended(
    ctx: &Ctx<'_>,
    outcome: Outcome,
    left: &[String],
    complete: impl FnOnce(&mut Value),
) -> Result<Outcome, Failure> {
    let mut printed = emit::result(ctx.json, &ctx.path[0], Ok(outcome));
    let mut document = document(ctx, &printed)?;
    complete(&mut document);
    let said = said(left);
    if let Some(diagnostics) = document["diagnostics"].as_array_mut() {
        diagnostics.push(serde_json::to_value(render::json(&said)).map_err(output_fault)?);
    }
    if ctx.json {
        printed.stdout =
            emit::bounded_run_json(&mut document, emit::JOB_REPORT_LIMIT).map_err(output_fault)?;
    } else {
        printed.stderr.push_str(&render::text(&said));
        printed.run_document = Some(document);
    }
    Ok(Outcome::supervised(printed))
}

fn document(ctx: &Ctx<'_>, printed: &emit::Printed) -> Result<Value, Failure> {
    if ctx.json {
        return serde_json::from_str(&printed.stdout).map_err(output_fault);
    }
    Ok(printed.run_document.clone().unwrap_or_default())
}

fn said(left: &[String]) -> Diagnostic {
    let names: Vec<_> = left.iter().map(|name| format!("`{name}`")).collect();
    let (names, were) = (
        names.join(", "),
        if left.len() == 1 { "was" } else { "were" },
    );
    Diagnostic::warning(
        &code::REUSED_PASS_MOVED,
        format!(
            "{names} {were} answered from the last pass, and then a file that the pass rests on \
             changed while the rest of the run went on. So the run started {names} at the end"
        ),
    )
    .next("fastgate explain FG6036")
}

#[cfg(test)]
mod tests {
    use super::{First, again};
    use serde_json::{Value, json};

    /// A report with each target's status, and with each thing said: its code, how severe it is, and
    /// of which target.
    fn report(rows: &[(&str, &str)], said: &[(&str, &str, &str)]) -> Value {
        let rows = rows.iter();
        let rows = rows.map(|(name, status)| json!({"name": name, "status": status}));
        let said = said.iter().map(
            |(code, severity, target)| json!({"code": code, "severity": severity, "cause": again::answered(target)}),
        );
        json!({
            "exit_code": 3,
            "targets": rows.collect::<Vec<_>>(),
            "diagnostics": said.collect::<Vec<_>>(),
        })
    }

    /// A red target that ran once more could be green by luck.
    #[test]
    fn only_an_answer_that_was_taken_back_gets_a_last_round() {
        let moved = ("FG6036", "error", "t");
        let all = [("w", "passed"), ("t", "not_run")];
        let warned = ("FG6038", "warning", "w");
        let first = First::of(&report(&all, &[moved, warned])).expect("a round");
        assert_eq!(first.moved, ["t".to_owned()].into());
        assert_eq!(first.ran.len(), 1);
        for (rows, said) in [
            (&[("w", "failed"), ("t", "not_run")][..], &[moved][..]),
            (&[("w", "no_tests"), ("t", "not_run")], &[moved]),
            (&all, &[moved, ("FG8011", "error", "t")]),
            (&[("w", "passed"), ("t", "passed")], &[moved]),
            // Nobody says why it has no result, or that is said of another one.
            (&all, &[]),
            (&all, &[("FG6036", "warning", "t")]),
            (&all, &[("FG6036", "error", "w")]),
            (&[("w", "not_run"), ("t", "not_run")], &[moved]),
        ] {
            assert!(
                First::of(&report(rows, said)).is_none(),
                "{rows:?} {said:?}"
            );
        }
    }
}
