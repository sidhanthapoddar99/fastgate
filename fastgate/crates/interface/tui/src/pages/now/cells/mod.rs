//! The cells of each kind of row. All of them begin with the state and the three names.

pub(super) mod run;
pub(super) mod wait;

use crate::cx::{Cx, Width};
use crate::fmt;
use crate::model::runs::{outcome, run_ended, run_name};
use crate::say::{cause, fitting};
use crate::theme::Role;
use fastgate_status::CommandRun;
use ratatui::text::Line;

/// The project, the target and the worktree. `widths`: those of the whole row.
fn names(
    cx: &Cx<'_>,
    project: &str,
    target: &str,
    worktree: &std::path::Path,
    widths: &[u16],
) -> [Line<'static>; 3] {
    let names = &cx.facts.names;
    let room = usize::from(widths.get(2).copied().unwrap_or(0));
    let short = match target {
        "several targets" => "several",
        "outputs of a run" => "outputs",
        _ => target,
    };
    [
        names.project(project),
        fitting(&[target, short], room),
        names.worktree(&worktree.to_string_lossy()),
    ]
    .map(Line::raw)
}

/// A moment today by the local clock, or how long ago it was.
fn clock(cx: &Cx<'_>, ms: u64) -> Line<'static> {
    let ms = i64::try_from(ms).unwrap_or(i64::MAX);
    let time = &cx.facts.time;
    let today = time.age(ms) == Some(0);
    let text = time.seconds(ms).filter(|_| today);
    Line::raw(text.unwrap_or_else(|| time.short(ms)))
}

/// A run that ended: how it went, what broke, how long it took and when that was.
pub(super) fn ended(cx: &Cx<'_>, r: &CommandRun) -> Vec<Line<'static>> {
    let t = cx.theme;
    let names = &cx.facts.names;
    let (sign, word, role) = outcome(&r.result);
    let took = match r.whole_ms {
        Some(ms) => t.span(Role::Text, fmt::took(ms)),
        None => t.span(Role::Dim, fmt::UNKNOWN),
    };
    let time = &cx.facts.time;
    let mut row = vec![
        Line::from(t.span(role, format!("{sign} {word}"))),
        Line::raw(names.project(&r.project)),
        Line::raw(run_name(r)),
        Line::raw(names.worktree(&r.worktree)),
        Line::raw(broke(r).unwrap_or_default()),
        Line::from(took),
        Line::raw(time.short(run_ended(r))),
    ];
    if cx.width > Width::Compact {
        row.push(Line::from(t.span(Role::Dim, time.ago(run_ended(r)))));
    }
    row
}

/// The first thing that went wrong, so a person knows whether to look.
pub(super) fn broke(r: &CommandRun) -> Option<String> {
    let first = r.failures.first();
    let why = first.and_then(|f| cause::kept(f).or_else(|| f.case_id.clone()));
    let edited = || {
        let changed = r.edited.as_ref()?;
        (!changed.is_empty()).then(|| "! files changed while it ran".to_owned())
    };
    why.or_else(edited)
}
