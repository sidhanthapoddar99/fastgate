//! Cache comparisons share their amount, heading and action with the command line.

use super::rows::{Suggestion, Wins};
use super::told::folder_of;
use crate::cx::Cx;
use crate::pages::lists::facts::Fact;
use crate::pages::lists::{Goes, More};
use fastgate_analyze::{CacheAmount, CacheBrief, MissAdvice, RebuildAdvice, Sure, WriteAdvice};
use fastgate_base::format::bytes;

pub(super) fn one(cx: &Cx<'_>, row: &WriteAdvice) -> Suggestion {
    let key = format!(
        "improve:writes:{}:{}:{}",
        row.project, row.outcome, row.target
    );
    comparison(
        cx,
        key,
        &row.project,
        (&row.target, Some("test")),
        row.brief(),
        &row.next,
    )
}

pub(super) fn programs(cx: &Cx<'_>, row: &RebuildAdvice) -> Suggestion {
    let mut names: Vec<_> = row.programs.iter().map(|p| &p.name).collect();
    names.sort_unstable();
    let key = format!("improve:builds:{}:{}:{names:?}", row.project, row.package);
    let mut advice = comparison(
        cx,
        key,
        &row.project,
        (&row.package, None),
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

pub(super) fn miss(cx: &Cx<'_>, row: &MissAdvice) -> Suggestion {
    let key = format!(
        "improve:misses:{}:{}:{}:{}:{:?}",
        row.project, row.kind, row.target, row.input, row.first_name
    );
    comparison(
        cx,
        key,
        &row.project,
        (&row.target, Some(&row.kind)),
        row.brief(),
        &row.next,
    )
}

fn comparison(
    cx: &Cx<'_>,
    key: String,
    project: &str,
    (about, kind): (&str, Option<&str>),
    brief: CacheBrief,
    next: &[String],
) -> Suggestion {
    let sure = match brief.amount {
        CacheAmount::Written(_) => Sure::Measured,
        CacheAmount::Output(_) | CacheAmount::Check(_) => Sure::AtMost,
    };
    Suggestion {
        key,
        title: brief.title,
        name: brief.action,
        project: Some(project.into()),
        about: about.into(),
        wins: Wins::Comparison(brief.amount),
        sure: Some(sure),
        open: true,
        state: None,
        aside: false,
        followed: None,
        ways: Default::default(),
        parts: Vec::new(),
        facts: vec![vec![
            Fact::new("Project", cx.facts.names.project(project)),
            Fact::new(if kind.is_some() { "Check" } else { "Package" }, about),
        ]],
        more: More::command(next, folder_of(cx, project)),
        goes: kind.map_or(Goes::Nowhere, |kind| Goes::Target {
            project: project.into(),
            kind: kind.into(),
            target: about.into(),
        }),
    }
}
