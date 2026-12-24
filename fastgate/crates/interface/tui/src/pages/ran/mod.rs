//! What a run did, told in full where a detail scrolls: what it used of the machine, why it did
//! not pass, and last its time line or its graph with each of its targets. A run that goes on tells what each
//! target does now. Every bar and every target says all that is known of it under the mouse.

mod broke;
mod builds;
mod ended;
mod live;
pub(crate) mod shape;
mod targets;
mod used;
mod went;

use crate::cx::Cx;
use crate::fmt;
use crate::model::runs::{FRESH, asked_fresh, run_reused, silent};
use crate::pages::said::Said;
use crate::theme::Role;
use crate::widgets::label;
pub(crate) use broke::is_told;
pub(crate) use builds::{shared_build, waited};
pub(crate) use ended::ended;
use fastgate_status::CommandRun;
pub(crate) use live::tip as doing_tip;
use ratatui::text::{Line, Span};
pub(crate) use targets::{never_started, reused, target};
pub(crate) use used::average;
pub(crate) use went::{part, whole};

/// What a value says that this fastgate, or this machine, did not keep. It is never a 0.
pub(crate) const NOT_KEPT: &str = "not recorded";

/// So many names stand in one line of a tip.
const MOST: usize = 6;

/// The first of them by name, and how many more there are.
pub(crate) fn some(names: &[&str]) -> String {
    let more = names.len().saturating_sub(MOST);
    let shown = names[..names.len() - more].join(", ");
    match more {
        0 => shown,
        n => format!("{shown} and {n} more"),
    }
}

/// What the run used. Nothing of one that ran no target or was stopped before it could say.
fn used(cx: &Cx<'_>, run: &CommandRun, place: (u16, u16)) -> Said {
    match run.targets.is_empty() || silent(run).is_some() {
        true => Said::default(),
        false => used::lines(cx, run, place),
    }
}

/// An empty line, which becomes a rule, and the name of a part.
fn head(cx: &Cx<'_>, title: &str, width: u16) -> [Line<'static>; 2] {
    let heading = crate::widgets::details::heading(cx.theme, title, width);
    [Line::default(), heading]
}

/// How many of its targets an earlier pass answered for, and why none where it asked for that.
/// No line when the run recorded no target with tests.
pub(crate) fn reuse(
    cx: &Cx<'_>,
    run: &CommandRun,
    (width, names): (u16, u16),
) -> Option<Line<'static>> {
    let t = cx.theme;
    let (reused, all) = run_reused(run)?;
    let mut said = vec![Span::raw(format!("{reused} of {all}"))];
    if asked_fresh(run) {
        let room = usize::from(width.saturating_sub(names)).saturating_sub(said[0].width());
        let why = [
            format!(", a run with {FRESH} reuses no pass"),
            format!(", {FRESH} reuses none"),
        ];
        let fits = why.into_iter().find(|why| fmt::cells(why) <= room);
        said.extend(fits.map(|why| t.span(Role::Dim, why)));
    }
    Some(label(t, "Reused", names, said))
}

/// The cells of a column of names: the longest one, with room for a bar beside it.
fn names_width<'a>(names: impl Iterator<Item = &'a str>, width: u16) -> usize {
    let longest = names.map(fmt::cells).max().unwrap_or(0);
    longest.min(usize::from(width) / 3)
}

/// A name in its column.
fn padded(name: &str, cells: usize) -> String {
    let name = fmt::fit(name, cells);
    let pad = cells - fmt::cells(&name);
    format!("{name}{}", " ".repeat(pad))
}

#[cfg(test)]
pub(crate) mod tests;
