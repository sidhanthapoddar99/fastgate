//! A plan as text for a person: each check with its last time and why it was chosen.

use super::{Times, older};
use fastgate_workspace::select::{
    Fate, Outcome, PathTrace, Pattern, Plan, Planned, Reason, RuleRef, Unseen, Why,
};
use std::fmt::Write;

/// Reasons shown per target; `--json` lists every one.
const REASONS_SHOWN: usize = 3;

/// The line of the config that a path matched, and where it stands.
fn rule(r: &RuleRef) -> String {
    let at = match r.pattern.source.line {
        Some(line) => format!("{}:{line}", r.pattern.source.file.display()),
        None => r.pattern.source.file.display().to_string(),
    };
    format!("`{}` ({at})", r.pattern.glob)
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
        Why::Reads { pattern } => format!("{path}: read by the check (`{}`)", pattern.glob),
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
        Why::ToolConfig => format!("{path}: tool config changed"),
        Why::UnverifiedInput => format!("{path}: no earlier input state is available"),
        Why::Unseen { by, kept_by } => unseen(path, *by, kept_by.as_ref()),
        Why::TrackedLinkChanged => {
            format!(
                "{path}: a tracked symlink changed, so every check but those with `when: asked` is selected"
            )
        }
        Why::HiddenIndexEntry => {
            format!(
                "{path}: the Git index can hide an edit to it, so every check but those with `when: asked` is selected"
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
            "{path}: the config says that Cargo package `{package}` reads `{}`",
            pattern.glob
        ),
        Why::CargoEvery { because } => format!("{path}: every package runs: {because}"),
        Why::CargoGraphUnavailable => {
            "Cargo metadata was unavailable, so the Rust check is included".into()
        }
        Why::FullRun => "no change set: the full run takes it".into(),
        Why::Follows { name } => format!("follows `{name}`, which the changes select"),
    }
}

/// Why a file that Git never lists led to a target.
fn unseen(path: &str, by: Unseen, kept_by: Option<&Pattern>) -> String {
    match (by, kept_by) {
        (Unseen::Declared, Some(line)) => format!(
            "{}:{}: `{}` keeps ignored files the check may read, which Git never shows",
            line.source.file.display(),
            line.source.line.unwrap_or(1),
            line.glob
        ),
        (Unseen::Declared, None) => {
            "the check counts ignored files its config names, which Git never shows".into()
        }
        (Unseen::Moved, _) if path.is_empty() => {
            "an ignored file the pass counts changed, or the record of them cannot be read".into()
        }
        (Unseen::Moved, _) => format!("{path}: an ignored file the pass counts changed"),
        (Unseen::Linked, _) if path.is_empty() => {
            "a file changed behind a link the pass counts".into()
        }
        (Unseen::Reach, _) if path.is_empty() => "a file changed in the reach of the pass".into(),
        (Unseen::Linked, _) => format!("{path}: behind a link the pass counts"),
        (Unseen::Everywhere, _) => format!("{path}: every check counts it"),
        (Unseen::Compiled, _) if path.is_empty() => {
            "a file changed that the check's build reads".into()
        }
        (Unseen::Compiled, _) => {
            format!("{path}: the check's build reads it, so the whole check runs")
        }
        (Unseen::NotGreen { since_ms }, _) if path.is_empty() => older::words(since_ms),
        (Unseen::NotGreen { since_ms }, _) => format!("{path}: {}", older::words(since_ms)),
        (Unseen::Reach, _) => {
            format!("{path}: in the reach of a pass that counts every listed file")
        }
    }
}

fn target(out: &mut String, times: &Times, p: &Planned, note: &str) {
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
    let _ = writeln!(out, "  {:<28} {last}{note}", p.name);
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

/// `1 check`, or `3 checks`.
fn counted(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

/// The line that says what a run would do with this plan.
fn verdict(plan: &Plan) -> String {
    let checks = counted(plan.run.len(), "check");
    match plan.outcome {
        Outcome::FullRun => format!("{checks}, the full run"),
        Outcome::Selected => {
            format!(
                "{checks} from {}",
                counted(plan.paths.len(), "changed path")
            )
        }
        Outcome::AllIgnored => {
            "no check: every changed path is ignored, so a run passes with exit 0".into()
        }
        Outcome::NothingChanged => {
            "no check: nothing changed, so a run exits 3, because nothing would be checked".into()
        }
    }
}

/// The whole plan. `header` says what it was selected from.
pub(crate) fn plan(times: &Times, plan: &Plan, header: &str) -> String {
    let mut out = format!("plan {header}: {}\n", verdict(plan));
    if !plan.run.is_empty() {
        out.push('\n');
    }
    for p in &plan.run {
        target(&mut out, times, p, "");
    }
    if !plan.covered.is_empty() {
        out.push_str("\ncovered, not run:\n");
        for c in &plan.covered {
            target(
                &mut out,
                times,
                &c.target,
                &format!("  (covered by {})", c.by),
            );
        }
    }
    out
}

/// One path's trace: the line that took it, the lines it also matched, and the checks that read it.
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
        let _ = writeln!(out, "  also matches, but the line above wins: {}", rule(r));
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
