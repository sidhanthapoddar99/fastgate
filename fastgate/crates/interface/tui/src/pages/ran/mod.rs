//! What a run did, told in full where a detail scrolls: where its time went, what it used of the
//! machine, and each of its targets. A run that goes on tells what each target does now. Every
//! bar and every target says all that is known of it under the mouse. One that ended tells last why
//! it did not pass.

mod broke;
mod ended;
mod live;
mod targets;
mod used;
mod went;

use crate::cx::Cx;
use crate::fmt;
use crate::model::runs::silent;
use crate::pages::said::Said;
use crate::theme::Role;
pub(crate) use ended::{Rows, ended};
use fastgate_status::CommandRun;
pub(crate) use live::doing;
use ratatui::text::Line;
pub(crate) use targets::{never_started, target};
pub(crate) use went::{means, whole};

/// What a value says that this fastgate, or this machine, did not keep. It is never a 0.
pub(crate) const NOT_KEPT: &str = "not recorded";

/// All that is kept of what a run did. Nothing for one that was stopped before it could say.
fn did(cx: &Cx<'_>, run: &CommandRun, (width, names): (u16, u16)) -> Said {
    let mut said = Said::default();
    if silent(run).is_some() {
        return said;
    }
    said.join(went::lines(cx, run, width));
    if !run.targets.is_empty() {
        said.join(used::lines(cx, run, (width, names)));
    }
    said.join(targets::lines(cx, run, width));
    said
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
