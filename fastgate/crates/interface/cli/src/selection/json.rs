//! A plan as the fields of `plan --json`. The shape is `schemas/commands/plan.json`.

use super::Times;
use fastgate_workspace::select::{
    Compiled, Fate, Outcome, PathTrace, Pattern, Plan, Planned, Reason, RuleRef, Rung,
    SelectionKind, Tier, Unseen, Why,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub(crate) fn outcome(o: Outcome) -> &'static str {
    match o {
        Outcome::FullRun => "full-run",
        Outcome::Selected => "selected",
        Outcome::AllIgnored => "all-ignored",
        Outcome::NothingChanged => "nothing-changed",
    }
}

pub(crate) fn tier(t: Tier) -> &'static str {
    match t {
        Tier::Fast => "fast",
        Tier::Heavy => "heavy",
    }
}

fn rung(r: Rung) -> &'static str {
    match r {
        Rung::Lint => "lint",
        Rung::Format => "format",
        Rung::Typecheck => "typecheck",
        Rung::Test => "test",
        Rung::Check => "check",
    }
}

fn selection(s: SelectionKind) -> &'static str {
    match s {
        SelectionKind::Default => "default",
        SelectionKind::Affected => "affected",
        SelectionKind::OptIn => "opt-in",
    }
}

fn pattern(p: &Pattern) -> Value {
    json!({ "glob": p.glob, "file": p.source.file, "line": p.source.line })
}

pub(crate) fn rule(r: &RuleRef) -> Value {
    json!({ "index": r.index, "glob": r.pattern.glob, "file": r.pattern.source.file, "line": r.pattern.source.line })
}

/// The kind of a reason that a file Git never lists gave.
const fn unseen(by: Unseen) -> &'static str {
    match by {
        Unseen::Declared => "ignored-declared",
        Unseen::Moved => "ignored-moved",
        Unseen::Linked => "ignored-linked",
        Unseen::Everywhere => "every-target",
        Unseen::Reach => "ignored-reach",
        Unseen::Compiled => "compiled-in",
        Unseen::NotGreen { .. } => "not-green",
    }
}

pub(crate) fn reason(r: &Reason) -> Value {
    let (kind, rule_ref, owner, via, read): (_, Option<&RuleRef>, Option<&str>, &[String], _) =
        match &r.why {
            Why::Reads { pattern: p } => ("reads", None, None, &[], Some(pattern(p))),
            Why::Database {
                database,
                pattern: p,
            } => (
                "database",
                None,
                Some(database.as_str()),
                &[],
                Some(pattern(p)),
            ),
            Why::Owner { rule, owner, via } => {
                ("owner", Some(rule), Some(owner), via.as_slice(), None)
            }
            Why::Selects { rule, owner, via } => {
                ("selects", Some(rule), Some(owner), via.as_slice(), None)
            }
            Why::ToolConfig => ("tool-config", None, None, &[], None),
            Why::UnverifiedInput => ("unverified-input", None, None, &[], None),
            Why::Unseen { by, kept_by } => {
                (unseen(*by), None, None, &[], kept_by.as_ref().map(pattern))
            }
            Why::TrackedLinkChanged => ("tracked-link-changed", None, None, &[], None),
            Why::HiddenIndexEntry => ("hidden-index-entry", None, None, &[], None),
            Why::CargoGraph { from, package } => (
                "cargo-graph",
                None,
                from.as_deref(),
                std::slice::from_ref(package),
                None,
            ),
            Why::CargoReader {
                from,
                package,
                pattern: p,
            } => (
                "cargo-graph",
                None,
                from.as_deref(),
                std::slice::from_ref(package),
                Some(pattern(p)),
            ),
            Why::CargoEvery { .. } => ("cargo-graph", None, None, &[], None),
            Why::CargoGraphUnavailable => ("cargo-graph-unavailable", None, None, &[], None),
            Why::FullRun => ("full-run", None, None, &[], None),
            Why::Follows { name } => ("follows", None, Some(name.as_str()), &[], None),
        };
    json!({
        "path": r.path,
        "kind": kind,
        "rule": rule_ref.map(rule),
        "owner": owner,
        "via": via,
        "pattern": read,
    })
}

fn target(compiled: &Compiled, times: &Times, p: &Planned) -> Value {
    let t = &compiled.model().targets[&p.name];
    let paths: BTreeSet<&str> = p.reasons.iter().filter_map(|r| r.path.as_deref()).collect();
    json!({
        "name": p.name,
        "rung": rung(t.rung),
        "selection": selection(t.selection),
        "tier": tier(t.tier),
        "last_time": times.get(&p.name),
        "paths": paths,
        "reasons": p.reasons.iter().map(reason).collect::<Vec<_>>(),
    })
}

fn path(t: &PathTrace) -> Value {
    let (fate, rule_ref, owner) = match &t.fate {
        Fate::Owned { rule, owner } => ("owned", Some(rule), Some(owner.as_str())),
        Fate::Ignored { rule } => ("ignored", Some(rule), None),
        Fate::Unowned => ("unowned", None, None),
        Fate::OutsideRoot => ("outside-root", None, None),
    };
    let also =
        |(matched, owner): &(RuleRef, String)| json!({ "owner": owner, "rule": rule(matched) });
    json!({
        "path": t.path,
        "fate": fate,
        "rule": rule_ref.map(rule),
        "owner": owner,
        "also_owned": t.also_owned.iter().map(also).collect::<Vec<_>>(),
        "readers": t.readers.iter().map(|(name, p)| json!({ "target": name, "pattern": pattern(p) })).collect::<Vec<_>>(),
        "databases": t.databases.iter().map(|(name, database, p)| json!({ "target": name, "database": database, "pattern": pattern(p) })).collect::<Vec<_>>(),
        "shadowed": t.shadowed.iter().map(rule).collect::<Vec<_>>(),
    })
}

/// The same fields for a full run of a rung that has nothing to check, which passes.
pub(crate) fn nothing() -> Vec<(&'static str, Value)> {
    vec![
        ("outcome", json!(outcome(Outcome::FullRun))),
        ("run_exit", json!(0)),
        ("targets", json!([])),
        ("covered", json!([])),
        ("paths", json!([])),
    ]
}

/// The plan's own fields of the document.
pub(crate) fn plan(compiled: &Compiled, times: &Times, plan: &Plan) -> Vec<(&'static str, Value)> {
    let covered: Vec<Value> = plan
        .covered
        .iter()
        .map(|c| {
            let mut v = target(compiled, times, &c.target);
            v["covered_by"] = json!(c.by);
            v
        })
        .collect();
    vec![
        ("outcome", json!(outcome(plan.outcome))),
        ("run_exit", json!(plan.outcome.run_exit())),
        (
            "targets",
            plan.run
                .iter()
                .map(|p| target(compiled, times, p))
                .collect(),
        ),
        ("covered", Value::Array(covered)),
        ("paths", plan.paths.iter().map(path).collect()),
    ]
}
