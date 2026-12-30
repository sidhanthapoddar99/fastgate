//! Pick a checkout before asking Git. Listing the projects costs no history reads.

use super::{Row, Table, Who, shown};
use crate::cx::Cx;
use crate::pages::{Column, Sort, Tile};
use crate::theme::Role;
use ratatui::text::Line;

pub(super) struct Folders;

impl Table for Folders {
    const TILED: bool = false;
    type Of = Option<String>;
    type Sums = ();

    fn sorts() -> &'static [Sort] {
        &[]
    }

    fn words() -> &'static [(&'static str, &'static str)] {
        &[]
    }

    fn about() -> &'static str {
        "Enter opens one project's files and Git history. An export has no checkout."
    }

    fn read(cx: &Cx<'_>) -> (Vec<Row<Self::Of>>, ()) {
        let row = |id: &String| Row {
            who: Who::Project(id.clone()),
            group: 0,
            vals: Vec::new(),
            of: super::folder(cx, id).map(|path| cx.facts.names.path(&path.to_string_lossy())),
        };
        (shown(cx).map(row).collect(), ())
    }

    fn tiles(_: &Cx<'_>, _: &()) -> Vec<Tile> {
        Vec::new()
    }

    fn sections(cx: &Cx<'_>, _: &[Row<Self::Of>], _: u16) -> Vec<(&'static str, Vec<Column>)> {
        let title = if cx.scope.study.export.is_some() {
            "An export has no folder. Press Enter on a project here."
        } else {
            "Choose one project with Enter"
        };
        vec![(title, vec![Column::rest("Folder")])]
    }

    fn cell(cx: &Cx<'_>, path: &Self::Of, _: &str, cells: u16) -> Line<'static> {
        match path {
            Some(path) => Line::raw(crate::say::tail(&crate::clean::text(path), cells.into())),
            None => Line::from(cx.theme.span(Role::Dim, crate::fmt::UNKNOWN)),
        }
    }
}
