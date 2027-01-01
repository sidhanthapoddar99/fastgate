//! Cache comparisons share their amount, heading and action with the command line.

use super::rows::{Suggestion, Wins};
use super::told::folder_of;
use crate::cx::Cx;
use crate::pages::lists::facts::Fact;
use crate::pages::lists::{Goes, More};
use fastgate_analyze::{CacheAmount, CacheBrief, MissAdvice, RamAdvice, RebuildAdvice};
use fastgate_analyze::{Sure, WriteAdvice};
use fastgate_base::format::bytes;

pub(super) fn one(cx: &Cx<'_>, row: &WriteAdvice, brief: CacheBrief) -> Suggestion {
    comparison(
        cx,
        &row.key(),
        &row.project,
        ("Check", &row.target, Some("test")),
        brief,
        &row.next,
    )
}

pub(super) fn programs(cx: &Cx<'_>, row: &RebuildAdvice) -> Suggestion {
    let mut advice = comparison(
        cx,
        &row.key(),
        &row.project,
        ("Package", &row.package, None),
        row.brief(),
        &row.next,
    );
    let sizes = row
        .programs
        .iter()
        .map(|p| Fact::new(&p.name, bytes(p.total_bytes)));
    advice.facts.push(sizes.collect());
    advice
}

pub(super) fn miss(cx: &Cx<'_>, row: &MissAdvice, brief: CacheBrief) -> Suggestion {
    let label = if row.group_checks > 1 {
        "Costliest check"
    } else {
        "Check"
    };
    comparison(
        cx,
        &row.key(),
        &row.project,
        (label, &row.target, Some(&row.kind)),
        brief,
        row.group_next(),
    )
}

pub(super) fn ram(cx: &Cx<'_>, row: &RamAdvice) -> Suggestion {
    comparison(
        cx,
        &row.key(),
        &row.project,
        ("Builds", "Rust", None),
        row.brief(),
        &row.next,
    )
}

/// `entry`: the key of its entry, which names its code and what it is about, and no number, so the
/// row stays the same one from run to run.
fn comparison(
    cx: &Cx<'_>,
    entry: &str,
    project: &str,
    (label, about, kind): (&str, &str, Option<&str>),
    brief: CacheBrief,
    next: &[String],
) -> Suggestion {
    let sure = match brief.amount {
        CacheAmount::Written(_) => Sure::Measured,
        CacheAmount::Output(_) | CacheAmount::Check(_) => Sure::AtMost,
    };
    let mut facts: Vec<Fact> = super::told::project(cx, Some(project))
        .into_iter()
        .collect();
    facts.push(Fact::new(label, about));
    if let Some(line) = brief.other_outcome {
        facts.push(Fact::new("Other outcome", line));
    }
    Suggestion {
        key: format!("improve:{project}:{entry}"),
        title: brief.title,
        name: brief.action,
        project: Some(project.into()),
        about: about.into(),
        wins: Wins::Comparison(brief.amount),
        sure: Some(sure),
        open: true,
        state: None,
        tag: None,
        aside: false,
        followed: None,
        ways: Default::default(),
        parts: Vec::new(),
        facts: vec![facts],
        more: More::command(next, folder_of(cx, project)),
        goes: kind.map_or(Goes::Nowhere, |kind| Goes::Target {
            project: project.into(),
            kind: kind.into(),
            target: about.into(),
        }),
    }
}
