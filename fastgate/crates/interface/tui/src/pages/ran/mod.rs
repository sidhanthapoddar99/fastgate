//! What a run did, told in full where a detail scrolls: what it used of the machine, why it did
//! not pass, and last its time line with each of its targets. A run that goes on tells what each
//! target does now. Every bar and every target says all that is known of it under the mouse.

mod broke;
mod ended;
mod live;
mod targets;
mod used;
mod went;

use crate::cx::Cx;
use crate::fmt;
use crate::model::runs::silent;
use crate::pages::opened;
use crate::pages::said::Said;
use crate::theme::Role;
pub(crate) use ended::{Rows, ended};
use fastgate_status::CommandRun;
pub(crate) use live::doing;
use ratatui::text::Line;
pub(crate) use targets::{never_started, reused, target};
pub(crate) use used::average;
pub(crate) use went::{part, whole};

/// What a value says that this fastgate, or this machine, did not keep. It is never a 0.
pub(crate) const NOT_KEPT: &str = "not recorded";

/// What the run used. Nothing of one that ran no target or was stopped before it could say.
fn used(cx: &Cx<'_>, run: &CommandRun, place: (u16, u16)) -> Said {
    match run.targets.is_empty() || silent(run).is_some() {
        true => Said::default(),
        false => used::lines(cx, run, place),
    }
}

/// Where its time went: the run and each of its targets, as bars and as a table.
fn time_line(cx: &Cx<'_>, run: &CommandRun, width: u16) -> Said {
    let mut said = Said::default();
    said.add(head(cx, "Time line".into(), reuse(run), width));
    said.join(opened::scrolled(cx, run, width));
    said
}

/// How many targets an earlier pass answered for.
fn reuse(run: &CommandRun) -> String {
    match (run.reused.len(), run.targets.len()) {
        (0, _) => String::new(),
        (_, 0) => "all reused".to_owned(),
        (n, _) => format!("{n} reused"),
    }
}

/// An empty line and the heading of a part, with a short note at the end of its rule.
fn head(cx: &Cx<'_>, title: String, note: String, width: u16) -> [Line<'static>; 2] {
    let t = cx.theme;
    let note = match note.is_empty() {
        true => Vec::new(),
        false => vec![t.span(Role::Dim, note)],
    };
    [
        Line::default(),
        crate::widgets::details::ruled(t, &title, note, width),
    ]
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
mod tests;
