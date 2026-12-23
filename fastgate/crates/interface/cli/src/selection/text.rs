//! A plan as text for a person: each target with its tier, its last time and why it was chosen.

use super::Times;
use super::json::tier;
use fastgate_workspace::select::{
    Compiled, Fate, Outcome, PathTrace, Pattern, Plan, Planned, Reason, RuleRef, Unseen, Why,
};
use std::fmt::Write;

/// Reasons shown per target; `--json` lists every one.
const REASONS_SHOWN: usize = 3;

fn rule(r: &RuleRef) -> String {
    let at = match r.pattern.source.line {
        Some(line) => format!("{}:{line}", r.pattern.source.file.display()),
        None => r.pattern.source.file.display().to_string(),
    };
    format!("rule {} `{}` ({at})", r.index, r.pattern.glob)
}

/// One reason in a line: the path, then why it led here.
pub(crate) fn reason(r: &Reason) -> String {
    let path = r.path.as_deref().unwrap_or("");
    let steps = |owner: &str, via: &[String]| {
        std::iter::once(owner)
            .chain(via.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(" → ")
    };
    match &r.why {
        Why::Reads { pattern } => format!("{path}: read by the target (`{}`)", pattern.glob),
        Why::Database { database, pattern } => format!(
            "{path}: builds or serves the test database `{database}` (`{}`)",
            pattern.glob
        ),
        Why::Owner {
            rule: rr,
            owner,
            via,
        } => format!("{path}: {} → {}", rule(rr), steps(owner, via)),
        Why::Selects {
            rule: rr,
            owner,
            via,
        } => {
            format!(
                "{path}: {} → {} (selected directly)",
                rule(rr),
                steps(owner, via)
            )
        }
        Why::Unowned => format!("{path}: outside all boundary paths"),
        Why::OutsideRoot => {
            format!("{path}: outside the project root")
        }
        Why::NoTargetReached { rule: rr, owner } => no_target(path, rr, owner.as_deref()),
        Why::ToolConfig => format!("{path}: tool config changed"),
        Why::UnverifiedInput => format!("{path}: no earlier input state is available"),
        Why::Unseen { by, kept_by } => unseen(path, *by, kept_by.as_ref()),
        Why::TrackedLinkChanged => {
            format!(
                "{path}: a tracked symlink changed, so every automatic target on this rung is selected"
            )
        }
        Why::HiddenIndexEntry => {
            format!(
                "{path}: the Git index can hide an edit to it, so every automatic target on this rung is selected"
            )
        }
        Why::CargoGraph { from, package } => match from {
            Some(from) if from == package => format!("{path}: Cargo package `{package}` changed"),
            Some(from) => format!("{path}: Cargo package `{package}` depends on `{from}`"),
            None => format!("{path}: shared Cargo input reaches package `{package}`"),
        },
        Why::CargoReader {
            package, pattern, ..
        } => format!(
            "{path}: `data-readers` says that Cargo package `{package}` reads `{}`",
            pattern.glob
        ),
        Why::CargoEvery { because } => format!("{path}: every package runs: {because}"),
        Why::CargoGraphUnavailable => {
            "Cargo metadata was unavailable, so the Rust target is included".into()
        }
        Why::FullRun => "no change set: the full run is every default target".into(),
        Why::Follows { name } => format!("follows `{name}`, which the changes select"),
    }
}

/// Why a file that Git never lists led to a target.
fn unseen(path: &str, by: Unseen, kept_by: Option<&Pattern>) -> String {
    match (by, kept_by) {
        (Unseen::Declared, Some(line)) => format!(
            "{}:{}: `{}` keeps ignored files the target may read, which Git never shows",
            line.source.file.display(),
            line.source.line.unwrap_or(1),
            line.glob
        ),
        (Unseen::Declared, None) => {
            "the target counts ignored files its config names, which Git never shows".into()
        }
        (Unseen::Moved, _) if path.is_empty() => "an ignored file the pass counts changed".into(),
        (Unseen::Moved, _) => format!("{path}: an ignored file the pass counts changed"),
        (Unseen::Linked, _) if path.is_empty() => {
            "a file changed behind a link the pass counts".into()
        }
        (Unseen::Reach, _) if path.is_empty() => "a file changed in the reach of the pass".into(),
        (Unseen::Linked, _) => format!("{path}: behind a link the pass counts"),
        (Unseen::Everywhere, _) => {
            format!("{path}: every target counts it, and no boundary or rule names it")
        }
        (Unseen::Compiled, _) if path.is_empty() => {
            "a file changed that the target's build reads".into()
        }
        (Unseen::Compiled, _) => {
            format!("{path}: the target's build reads it, and its boundary leaves it out")
        }
        (Unseen::Reach, _) => {
            format!("{path}: in the reach of a pass that counts every listed file")
        }
    }
}

/// Why a path that was meant to select a target selected none.
fn no_target(path: &str, rr: &RuleRef, owner: Option<&str>) -> String {
    match owner {
        Some(owner) => format!("{path}: {} → `{owner}` reaches no target", rule(rr)),
        None => format!(
            "{path}: {} ignores it and only opt-in targets read it",
            rule(rr)
        ),
    }
}

fn target(out: &mut String, compiled: &Compiled, times: &Times, p: &Planned, note: &str) {
    let t = &compiled.model().targets[&p.name];
    let last = times.get(&p.name).map_or_else(
        || "never run".to_owned(),
        |s| {
            format!(
                "last {:.1}s, p50 {:.1}s, p95 {:.1}s",
                s.last_ms / 1000.0,
                s.p50_ms / 1000.0,
                s.p95_ms / 1000.0
            )
        },
    );
    let _ = writeln!(out, "  {:<28} {:<6} {last}{note}", p.name, tier(t.tier));
    for r in p.reasons.iter().take(REASONS_SHOWN) {
        let _ = writeln!(out, "      {}", reason(r));
    }
    if p.reasons.len() > REASONS_SHOWN {
        let _ = writeln!(
            out,
            "      and {} more (--json lists every one)",
            p.reasons.len() - REASONS_SHOWN
        );
    }
}

/// The line that says what a run would do with this plan.
fn verdict(plan: &Plan) -> String {
    let n = plan.run.len();
    match plan.outcome {
        Outcome::FullRun => format!("{n} target(s): the full run"),
        Outcome::Selected => format!("{n} target(s) from {} changed path(s)", plan.paths.len()),
        Outcome::Unowned | Outcome::NoTargetReached => {
            format!("{n} target(s) reached by the changes")
        }
        Outcome::AllIgnored => {
            "no target: every changed path is ignored, so a run passes with exit 0".into()
        }
        Outcome::NothingChanged => {
            "no target: nothing changed, so a run exits 3, because nothing would be checked".into()
        }
    }
}

/// The whole plan. `header` says what it was selected from.
pub(crate) fn plan(compiled: &Compiled, times: &Times, plan: &Plan, header: &str) -> String {
    let mut out = format!("plan {header}: {}\n", verdict(plan));
    if !plan.run.is_empty() {
        out.push('\n');
    }
    for p in &plan.run {
        target(&mut out, compiled, times, p, "");
    }
    if !plan.covered.is_empty() {
        out.push_str("\ncovered, not run:\n");
        for c in &plan.covered {
            target(
                &mut out,
                compiled,
                times,
                &c.target,
                &format!("  (covered by {})", c.by),
            );
        }
    }
    out
}

/// One path's trace: the rule that took it, the rules it also matched, and the targets that read it.
pub(crate) fn trace(t: &PathTrace) -> String {
    let mut out = format!("{}\n", t.path);
    match &t.fate {
        Fate::Owned { rule: r, owner } => {
            let _ = writeln!(out, "  owner: {owner}, from {}", rule(r));
        }
        Fate::Ignored { rule: r } => {
            let _ = writeln!(out, "  ignored, by {}", rule(r));
        }
        Fate::Unowned => out.push_str("  outside all boundary paths\n"),
        Fate::OutsideRoot => out.push_str("  outside the project root\n"),
    }
    for (r, owner) in &t.also_owned {
        let _ = writeln!(out, "  also owned by {owner}, from {}", rule(r));
    }
    for r in &t.shadowed {
        let _ = writeln!(
            out,
            "  also matches, but loses to the rule above: {}",
            rule(r)
        );
    }
    for (name, p) in &t.readers {
        let _ = writeln!(out, "  read by {name} (`{}`)", p.glob);
    }
    for (name, database, p) in &t.databases {
        let _ = writeln!(
            out,
            "  builds or serves the database `{database}` of {name} (`{}`)",
            p.glob
        );
    }
    out
}
