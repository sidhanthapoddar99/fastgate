//! Under the machine: the folder the view was opened in, and the switch that shows only its
//! project on every page. Outside a project the switch is grey and says why.

use super::machine::Shown;
use crate::app::App;
use crate::cx::Cx;
use crate::fmt;
use crate::theme::Role;
use fastgate_status::Part;
use ratatui::text::Line;

/// The lines it takes, with the line between it and the machine.
pub(super) const ROWS: u16 = 3;

const NONE: &str =
    "Open fastgate tui in a project, a folder with a fastgate.toml that has run, to filter by it.";

/// The blank line, the folder, then the switch.
pub(super) fn lines(app: &App, cx: &Cx<'_>, width: u16) -> Vec<Shown> {
    let t = cx.theme;
    let full = folder(cx);
    let short = fmt::fit(&short(cx, &full), usize::from(width));
    let on = app.scope.project.is_some() && app.scope.project == cx.facts.here;
    let (sign, role, says) = match (&cx.facts.here, on) {
        (None, _) => ("○", Role::Dim, NONE.to_owned()),
        (Some(_), true) => (
            "●",
            Role::Accent,
            "Only this project, on every page. Click for all projects.".to_owned(),
        ),
        (Some(id), false) => (
            "○",
            Role::Text,
            format!(
                "Click to show only {} on every page.",
                cx.facts.names.project(id)
            ),
        ),
    };
    let path_role = if cx.facts.here.is_some() {
        Role::Text
    } else {
        Role::Dim
    };
    vec![
        Shown::plain(Line::default()),
        Shown {
            line: Line::from(t.span(path_role, short)),
            says: Some(full),
            switch: false,
        },
        Shown {
            line: Line::from(vec![t.span(role, sign), t.span(role, " this project")]),
            says: Some(says),
            switch: true,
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
