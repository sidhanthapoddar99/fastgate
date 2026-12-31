//! Under the machine: the folder the view was opened in, with its project and checkout.

use super::machine::Shown;
use crate::cx::Cx;
use crate::fmt;
use crate::theme::Role;
use fastgate_status::Part;
use ratatui::text::Line;

/// The lines it takes, with the line between it and the machine.
pub(super) const ROWS: u16 = 2;

/// The blank line, then the folder.
pub(super) fn lines(cx: &Cx<'_>, width: u16) -> Vec<Shown> {
    let full = folder(cx);
    let short = fmt::fit(&short(cx, &full), usize::from(width));
    let role = match cx.facts.here {
        Some(_) => Role::Text,
        None => Role::Dim,
    };
    vec![
        Shown::plain(Line::default()),
        Shown {
            line: Line::from(cx.theme.span(role, short)),
            clear: false,
            says: Some(full),
        },
    ]
}

/// The project and its worktree, `fastgate slot-3`, else the folder's own name.
fn short(cx: &Cx<'_>, full: &str) -> String {
    let names = &cx.facts.names;
    match &cx.facts.here {
        Some(id) => format!("{} {}", names.project(id), names.worktree(full)),
        None => full
            .rsplit(['/', '\\'])
            .find(|p| !p.is_empty())
            .unwrap_or(full)
            .to_owned(),
    }
}

/// The project's root where its config was read, else the folder the view was opened in.
fn folder(cx: &Cx<'_>) -> String {
    match &cx.doc.config {
        Part::Read(config) => config.root.to_string_lossy().into_owned(),
        _ => cx.doc.folder.to_string_lossy().into_owned(),
    }
}
