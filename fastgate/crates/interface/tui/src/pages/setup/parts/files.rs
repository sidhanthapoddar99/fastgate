//! The project's other config files: a row each with its path, what it is and how many settings
//! it holds. Enter shows its text.

use crate::catalogue::Source;
use crate::cx::Cx;
use crate::fmt;
use crate::pages::Column;
use crate::pages::setup::{Setup, setting};
use crate::theme::Role;
use ratatui::text::Line;

/// The file by its path inside the project.
pub(in crate::pages::setup) fn path(setup: &Setup, cx: &Cx<'_>, source: &Source) -> String {
    setting::file(cx, setup.root.as_deref(), &source.file)
}

/// `3 settings`, `1 setting` or `no settings`.
pub(in crate::pages::setup) fn count(source: &Source) -> String {
    match source.keys.len() {
        0 => "no settings".to_owned(),
        1 => "1 setting".to_owned(),
        n => format!("{n} settings"),
    }
}

pub(in crate::pages::setup) fn columns(setup: &Setup, cx: &Cx<'_>) -> Vec<Column> {
    let widest = |cells: &dyn Fn(&Source) -> usize| {
        let most = setup.sources.iter().map(cells).max().unwrap_or(0);
        u16::try_from(most).unwrap_or(u16::MAX)
    };
    let file = widest(&|s| fmt::cells(&path(setup, cx, s)));
    if cx.narrow() {
        return vec![Column::rest("File"), Column::left("Sets", 11)];
    }
    let role = widest(&|s| fmt::cells(&s.role)).clamp(10, 24);
    vec![
        Column::left("File", file.clamp(12, (cx.list / 2).max(24))),
        Column::left("What it is", role),
        Column::rest("Sets"),
    ]
}

pub(in crate::pages::setup) fn cells(
    setup: &Setup,
    cx: &Cx<'_>,
    at: usize,
    widths: &[u16],
) -> Vec<Line<'static>> {
    let t = cx.theme;
    let source = &setup.sources[at];
    let file = Line::raw(path(setup, cx, source));
    let count = Line::from(t.span(Role::Dim, count(source)));
    match widths.len() {
        ..3 => vec![file, count],
        _ => vec![
            file,
            Line::from(t.span(Role::Dim, source.role.clone())),
            count,
        ],
    }
}

/// What `?` says of the file: its role and the settings it holds.
pub(in crate::pages::setup) fn explain(
    setup: &Setup,
    cx: &Cx<'_>,
    at: usize,
) -> Vec<(String, String)> {
    let source = &setup.sources[at];
    let mut said = vec![
        ("File".to_owned(), path(setup, cx, source)),
        ("What it is".to_owned(), source.role.clone()),
    ];
    if !source.keys.is_empty() {
        said.push(("Sets".to_owned(), source.keys.join(", ")));
    }
    said
}
