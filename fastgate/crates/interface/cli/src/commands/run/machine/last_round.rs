//! The last round of a run. A stored pass answered a target, and the rest of the run then changed a
//! file that the pass rests on, such as a program that another target builds. That pass is gone, and
//! the files stand still now, so the run starts the target once, at the end.
//!
//! It is an ordinary run of the same targets: each of the others is answered by the pass it just
//! stored. A cacheable target that passed earlier without keeping a pass joins the last round too.
//! The last round can turn green only when every target it ran keeps a pass that still matches at
//! the end, so a tree that keeps moving still ends in exit 3.

mod settle;
#[cfg(test)]
mod tests;

use super::{Ctx, Diagnostic, Failure, Outcome, again, output_fault};
use crate::frame::{emit, render};
use fastgate_diag::codes::run as code;
use fastgate_run::TargetStatus;
use fastgate_run::verdict_cache::{Answered, Moved};
use fastgate_workspace::config::Config;
use serde_json::Value;
use settle::{refuse_green, unsettled, unstored_why};
use std::collections::{BTreeMap, BTreeSet};

/// A recovery on a second attempt cannot decide a pass. A run and a gate both
/// need a fresh attempt, including the parts that might have stored a pass.
pub(in crate::commands) struct Confirmation {
    pub warnings: Vec<Diagnostic>,
    fresh: BTreeSet<String>,
}

impl Confirmation {
    /// No other error or failed case may disappear in a repeat.
    pub(in crate::commands) fn of(doc: &Value, config: &Config) -> Option<Self> {
        let mut warnings = Vec::new();
        for d in crate::runview::rows(doc, "diagnostics").filter(|d| d["severity"] == "error") {
            if d["code"] != code::EXTRA_CASES.id {
                return None;
            }
            let warning = Diagnostic::warning(&code::FLAKY_CASE, d["cause"].as_str()?);
            warnings.push(match d["target"].as_str() {
                Some(target) => warning.about(target),
                None => warning,
            });
        }
        let mut fresh = BTreeSet::new();
        for row in crate::runview::rows(doc, "targets") {
            if row["status"] == TargetStatus::Passed.name() {
                continue;
            }
            let failed = row["cases"]["failed"].as_u64().unwrap_or(0);
            if row["status"] != TargetStatus::NotRun.name() || failed > 0 {
                return None;
            }
            let names = config.execution_names(row["name"].as_str()?);
            fresh.extend(names.map(str::to_owned));
        }
        (!fresh.is_empty() && !warnings.is_empty()).then_some(Self { warnings, fresh })
    }

    pub(in crate::commands) fn require_fresh(&self, answered: &mut Answered) {
        answered.confirming = true;
        answered.passes.retain(|name, _| !self.fresh.contains(name));
        answered.sampled.extend(self.fresh.iter().cloned());
    }
}

/// Callbacks supplied by the coordinator for deciding, running, and verifying a last round.
pub(in crate::commands::run) struct Hooks<A, L, G, R> {
    /// Whether `name` always runs (`reuse: false`), so it must never join a last round.
    pub always: A,
    /// Looks up which targets have a valid stored pass right after the first round.
    pub look: L,
    /// Runs the remaining targets once more with the answers from `look`.
    pub again: G,
    /// Re-checks the targets run in the last round at its end to prove they match one quiet tree.
    pub recheck: R,
}

/// What a run left that ended without a result for the targets `moved`, and with a pass for every
/// other one.
struct First {
    moved: BTreeSet<String>,
    /// Passed fresh targets whose pass was not stored in the first round.
    not_stored: BTreeSet<String>,
    /// Unique changed-input descriptions carried from the first round's FG6036 errors.
    reasons: Vec<String>,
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
        if document["exit_code"] != 3 || !others.iter().all(waits) || !only {
            return None;
        }
        let ran: Vec<_> = passed
            .into_iter()
            .filter(|row| !crate::runview::reused::is(row))
            .collect();
        let not_stored = ran
            .iter()
            .filter(|row| unstored_why(row).is_some())
            .filter_map(|row| row["name"].as_str().map(str::to_owned))
            .collect();
        let mut reasons = Vec::new();
        for err in &errors {
            if err["code"] == code::REUSED_PASS_MOVED.id
                && let Some(cause) = err["cause"].as_str()
                && let Some(what) = cause
                    .split_once(", and then ")
                    .and_then(|(_, rest)| rest.split_once(" while the rest of the run went on"))
                    .map(|(what, _)| what.to_owned())
                && !reasons.contains(&what)
            {
                reasons.push(what);
            }
        }
        Some(Self {
            moved,
            not_stored,
            reasons,
            ran,
            steps: list("steps"),
        })
    }

    /// Whether every target in `left` is allowed to run in the last round.
    fn allows(&self, left: &[String], answered: &Answered, always: &impl Fn(&str) -> bool) -> bool {
        !left.is_empty()
            && left.iter().all(|name| {
                self.moved.contains(name)
                    || (self.not_stored.contains(name) && !always(name))
                    || answered.sampled.contains(name)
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
/// alone because its answer was taken back, `hooks.again` runs what `hooks.look` finds no pass for.
pub(in crate::commands::run) fn after<A, L, G, R>(
    ctx: &Ctx<'_>,
    outcome: Outcome,
    targets: &[String],
    hooks: Hooks<A, L, G, R>,
) -> Result<Outcome, Failure>
where
    A: Fn(&str) -> bool,
    L: FnOnce() -> Answered,
    G: FnOnce(Answered) -> Result<Outcome, Failure>,
    R: FnOnce(&[String]) -> BTreeMap<String, Moved>,
{
    let hooks = Hooks {
        always: hooks.always,
        look: hooks.look,
        again: |answered| (hooks.again)(answered).map(Some),
        recheck: hooks.recheck,
    };
    let outcome = after_or(ctx, outcome, targets, hooks)?;
    Ok(outcome.expect("again always returns Some"))
}

/// As [`after`], letting `hooks.again` return `Ok(None)` to stop and ask the supervisor for a
/// fresh reservation (e.g., when a late-starting check needs a service not covered by the lease).
pub(in crate::commands::run) fn after_or<A, L, G, R>(
    ctx: &Ctx<'_>,
    outcome: Outcome,
    targets: &[String],
    hooks: Hooks<A, L, G, R>,
) -> Result<Option<Outcome>, Failure>
where
    A: Fn(&str) -> bool,
    L: FnOnce() -> Answered,
    G: FnOnce(Answered) -> Result<Option<Outcome>, Failure>,
    R: FnOnce(&[String]) -> BTreeMap<String, Moved>,
{
    if outcome.exit_code(ctx.json) != 3 {
        return Ok(Some(outcome));
    }
    let printed = emit::result(ctx.json, &ctx.path[0], Ok(outcome));
    let Some(first) = First::of(&document(ctx, &printed)?) else {
        return Ok(Some(Outcome::supervised(printed)));
    };
    let answered = (hooks.look)();
    let left = answered.left(targets);
    if !first.allows(&left, &answered, &hooks.always) {
        return Ok(Some(Outcome::supervised(printed)));
    }
    let (moved, extra): (Vec<_>, Vec<_>) = left
        .iter()
        .cloned()
        .partition(|name| first.moved.contains(name));
    let Some(last) = (hooks.again)(answered)? else {
        return Ok(None);
    };
    let mut printed = emit::result(ctx.json, &ctx.path[0], Ok(last));
    let mut doc = document(ctx, &printed)?;
    let reasons = first.reasons.clone();
    first.complete(&mut doc);
    if let Some((refused, diags)) = unsettled(&doc, &left, hooks.recheck) {
        refuse_green(ctx, &mut printed, &mut doc, &refused, &diags)?;
        return Ok(Some(Outcome::supervised(printed)));
    }
    finish_document(ctx, printed, doc, &said(&moved, &extra, &reasons)).map(Some)
}

/// The `outcome` of the last round, which started `left` once more, with what `complete` adds.
pub(in crate::commands::run) fn ended(
    ctx: &Ctx<'_>,
    outcome: Outcome,
    left: &[String],
    reasons: &[String],
    complete: impl FnOnce(&mut Value),
) -> Result<Outcome, Failure> {
    let printed = emit::result(ctx.json, &ctx.path[0], Ok(outcome));
    let mut doc = document(ctx, &printed)?;
    complete(&mut doc);
    finish_document(ctx, printed, doc, &said(left, &[], reasons))
}

fn finish_document(
    ctx: &Ctx<'_>,
    mut printed: emit::Printed,
    mut doc: Value,
    warning: &Diagnostic,
) -> Result<Outcome, Failure> {
    if let Some(diagnostics) = doc["diagnostics"].as_array_mut() {
        diagnostics.push(serde_json::to_value(render::json(warning)).map_err(output_fault)?);
    }
    if ctx.json {
        printed.stdout =
            emit::bounded_run_json(&mut doc, emit::JOB_REPORT_LIMIT).map_err(output_fault)?;
    } else {
        printed.stderr.push_str(&render::text(warning));
        printed.run_document = Some(doc);
    }
    Ok(Outcome::supervised(printed))
}

pub(super) fn document(ctx: &Ctx<'_>, printed: &emit::Printed) -> Result<Value, Failure> {
    if ctx.json {
        return serde_json::from_str(&printed.stdout).map_err(output_fault);
    }
    Ok(printed.run_document.clone().unwrap_or_default())
}

fn said(moved: &[String], extra: &[String], reasons: &[String]) -> Diagnostic {
    let list = |names: &[String]| {
        names
            .iter()
            .map(|name| format!("`{name}`"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let moved_names = list(moved);
    let were = if moved.len() == 1 { "was" } else { "were" };
    let what = if reasons.is_empty() {
        "a file that the pass rests on changed".to_owned()
    } else {
        reasons.join("; ")
    };
    let tail = if extra.is_empty() {
        String::new()
    } else {
        format!(", along with {}, which kept no pass earlier", list(extra))
    };
    Diagnostic::warning(
        &code::REUSED_PASS_MOVED,
        format!(
            "{moved_names} {were} answered from the last pass, and then {what} while the rest \
             of the run went on. So the run started {moved_names} at the end{tail}"
        ),
    )
    .next("fastgate explain FG6036")
}
