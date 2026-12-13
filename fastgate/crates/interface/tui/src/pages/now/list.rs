//! Which runs are listed, in what order, and what finds them.

use super::cells::broke;
use super::live::{self, Left};
use super::{Place, Row};
use crate::copy::same_worktree;
use crate::cx::Cx;
use crate::model::runs::{outcome, run_ended, run_name};
use crate::pages::{Item, RowKey, Val};
use fastgate_status::{CommandRun, QueueView, Running, Waiting};
use std::cmp::Reverse;
use std::path::Path;

/// The page is about now, so more than this belongs to Runs.
const MOST: usize = 10;

/// The runs that the project filter lets through: first what runs, what is late on top, then what
/// waits by its place in line. A claim is a part of a run and no row of its own.
pub(super) fn live(cx: &Cx<'_>, q: &QueueView) -> Vec<Place> {
    let shown = |(_, r): &(usize, &Running)| !r.claim && cx.shows(&r.project);
    let mut runs: Vec<(usize, &Running)> = q.running.iter().enumerate().filter(shown).collect();
    runs.sort_by_key(|(_, r)| live::order(r));
    let mut waits: Vec<(usize, &Waiting)> = q.waiting.iter().enumerate().collect();
    waits.retain(|(_, w)| cx.shows(&w.project));
    // Place 0 is a run that starts at its next look, or one that lost its place.
    waits.sort_by_key(|(_, w)| (w.place == 0 && w.kind.is_some(), w.place));
    let runs = runs.into_iter().map(|(at, _)| Place::Run(at));
    runs.chain(waits.into_iter().map(|(at, _)| Place::Wait(at)))
        .collect()
}

/// The runs that ended last, the newest first. A run that the queue still lists has its row
/// already.
pub(super) fn finished(cx: &Cx<'_>) -> Vec<Place> {
    let Ok(c) = cx.commands() else {
        return Vec::new();
    };
    let live = |r: &CommandRun| {
        cx.queue()
            .is_ok_and(|q| q.running.iter().any(|o| o.run == r.id))
    };
    let shown = c.runs.iter().enumerate();
    let shown = shown.filter(|(_, r)| cx.shows(&r.project) && !live(r));
    let mut runs: Vec<(usize, i64)> = shown.map(|(at, r)| (at, run_ended(r))).collect();
    runs.sort_by_key(|(_, ms)| Reverse(*ms));
    let places = runs.into_iter().map(|(at, _)| Place::Ended(at));
    places.take(MOST).collect()
}

pub(super) fn item(cx: &Cx<'_>, group: usize, row: Row<'_>) -> Item {
    match row {
        Row::Run(r) => {
            let state = if r.holder_alive { "running" } else { "stuck" };
            let left = match live::left(r, 0) {
                Left::For(ms) => Val::Num(ms),
                Left::Over(_) => Val::Num(0),
                Left::Unknown => Val::Missing,
            };
            let of = (r.run.as_str(), r.project.as_str(), r.worktree.as_path());
            made(cx, group, of, &r.target, &[state], left)
        }
        Row::Wait(w) => {
            let left = w.estimate_ms.map_or(Val::Missing, Val::Num);
            let of = (w.run.as_str(), w.project.as_str(), w.worktree.as_path());
            made(cx, group, of, &w.target, &["waiting", &w.why], left)
        }
        Row::Ended(r) => {
            let why = broke(r).unwrap_or_default();
            let mut words = vec![outcome(&r.result).1, &r.command, &why];
            words.extend(r.targets.iter().map(|t| t.target.as_str()));
            // In this group the newest stands first, also when the rows are sorted by the time.
            let when = Val::Num(u64::try_from(run_ended(r)).unwrap_or(0));
            let of = (r.id.as_str(), r.project.as_str(), Path::new(&r.worktree));
            made(cx, group, of, &run_name(r), &words, when)
        }
        Row::Unread(why) => Item {
            key: RowKey("queue:unread".into()),
            group,
            find: format!("unknown {why}").to_lowercase(),
            vals: vec![Val::Missing, Val::Missing, Val::Missing],
        },
    }
}

fn made(
    cx: &Cx<'_>,
    group: usize,
    (id, project, worktree): (&str, &str, &Path),
    target: &str,
    words: &[&str],
    time: Val,
) -> Item {
    let names = &cx.facts.names;
    let project = names.project(project);
    let tree = names.worktree(&worktree.to_string_lossy());
    let here = same_worktree(worktree, &cx.doc.folder);
    let here = if here { "here" } else { "" };
    let words = words.join(" ");
    Item {
        // The same ID while it waits, runs and has ended, so the mark follows the run.
        key: RowKey(format!("run:{id}")),
        group,
        find: format!("{project} {target} {tree} {here} {words}").to_lowercase(),
        vals: vec![Val::Text(project), Val::Text(target.to_owned()), time],
    }
}
