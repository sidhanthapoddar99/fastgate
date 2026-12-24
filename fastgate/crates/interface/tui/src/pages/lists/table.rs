//! A list as plain data: its columns, of which a narrow box leaves some out, and its rows, each with
//! its cells, its facts, what shows more of it and where Enter goes.

use super::facts::Group;
use crate::cx::Cx;
use crate::fmt;
use crate::pages::{Column, Drawn, Side, Size};
use crate::theme::Role;
use crate::widgets::{dotted, filled};
use ratatui::text::Line;
use std::path::PathBuf;

pub(crate) struct List {
    pub(crate) title: String,
    pub(crate) columns: Vec<Head>,
    pub(crate) rows: Vec<Row>,
}

/// A column with its rank: where there is no room for all, those with the highest rank go first.
pub(crate) struct Head {
    name: &'static str,
    size: Size,
    side: Side,
    rank: u8,
}

/// The cells that the column which takes the rest needs before another one may stand beside it.
const REST: u16 = 22;

impl Head {
    pub(crate) fn words(name: &'static str, cells: u16, rank: u8) -> Self {
        Self::new(name, Size::Cells(cells), Side::Left, rank)
    }

    pub(crate) fn number(name: &'static str, cells: u16, rank: u8) -> Self {
        Self::new(name, Size::Cells(cells), Side::Right, rank)
    }

    /// The one that takes the rest. It always stands.
    pub(crate) fn rest(name: &'static str) -> Self {
        Self::new(name, Size::Rest, Side::Left, 0)
    }

    fn new(name: &'static str, size: Size, side: Side, rank: u8) -> Self {
        Self {
            name,
            size,
            side,
            rank,
        }
    }

    fn column(&self) -> Column {
        match (self.size, self.side) {
            (Size::Rest, _) => Column::rest(self.name),
            (Size::Cells(cells), Side::Left) => Column::left(self.name, cells),
            (Size::Cells(cells), Side::Right) => Column::right(self.name, cells),
        }
    }
}

impl List {
    /// The columns that have room in `width` cells.
    pub(crate) fn columns(&self, width: u16) -> Vec<Column> {
        let mut most = self.columns.iter().map(|head| head.rank).max().unwrap_or(0);
        loop {
            let kept = self.columns.iter().filter(|head| head.rank <= most);
            let columns: Vec<Column> = kept.map(Head::column).collect();
            if most == 0 || crate::shell::layout::needs(&columns) + REST <= width {
                return columns;
            }
            most -= 1;
        }
    }
}

pub(crate) struct Row {
    /// What it is, so a new answer keeps the mark on it.
    pub(crate) key: String,
    /// One for each of its list's columns.
    pub(crate) cells: Vec<Cell>,
    /// What stands first in its details.
    pub(crate) name: String,
    pub(crate) facts: Vec<Group>,
    /// What shows more of it, which `c` copies.
    pub(crate) more: More,
    pub(crate) goes: Goes,
}

#[derive(Clone)]
pub(crate) struct More {
    /// What stands over it.
    pub(crate) name: &'static str,
    /// A command as a person types it, or a folder.
    pub(crate) text: String,
    /// Where the command must run. `None`: anywhere.
    pub(crate) folder: Option<PathBuf>,
    /// What to know before it is used.
    pub(crate) note: Option<String>,
}

impl More {
    pub(crate) fn command(words: &[String], folder: Option<PathBuf>) -> Self {
        let words: Vec<String> = words.iter().map(|word| crate::copy::quote(word)).collect();
        Self {
            name: "See more",
            text: words.join(" "),
            folder,
            note: None,
        }
    }
}

/// Where Enter goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Goes {
    Nowhere,
    /// The run with this ID.
    Run(String),
    /// A target on the page Speed.
    Target {
        project: String,
        kind: String,
        target: String,
    },
    /// A finding on the page Improve, by its row there.
    Finding(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Cell {
    Text(String, Role),
    /// A project by its ID.
    Project(String),
}

impl Cell {
    pub(crate) fn new(text: impl AsRef<str>) -> Self {
        Self::Text(crate::clean::text(text.as_ref()), Role::Text)
    }

    pub(crate) fn dim(text: impl AsRef<str>) -> Self {
        Self::new(text).colour(Role::Dim)
    }

    pub(crate) fn colour(self, role: Role) -> Self {
        match self {
            Self::Text(text, _) => Self::Text(text, role),
            project => project,
        }
    }

    /// There is no such number.
    pub(crate) fn none() -> Self {
        Self::dim("—")
    }

    fn line(&self, cx: &Cx<'_>, width: u16) -> Line<'static> {
        match self {
            Self::Text(text, role) => {
                Line::from(cx.theme.span(*role, fmt::fit(text, usize::from(width))))
            }
            Self::Project(id) => {
                let name = fmt::fit(&cx.facts.names.project(id), usize::from(width.max(2) - 2));
                dotted(Some(cx.theme.project(id)), name)
            }
        }
    }

    /// What find looks in.
    fn find(&self, cx: &Cx<'_>) -> String {
        match self {
            Self::Text(text, _) => text.to_lowercase(),
            Self::Project(id) => cx.facts.names.project(id).to_lowercase(),
        }
    }
}

impl Row {
    pub(crate) fn find(&self, cx: &Cx<'_>) -> String {
        let cells: Vec<String> = self.cells.iter().map(|cell| cell.find(cx)).collect();
        cells.join(" ")
    }

    /// The cells of the columns that are drawn.
    pub(crate) fn draw(&self, cx: &Cx<'_>, list: &List, drawn: Drawn<'_>) -> Vec<Line<'static>> {
        let cell = |name: &str| {
            let at = list.columns.iter().position(|head| head.name == name)?;
            Some((self.cells.get(at)?, list.columns[at].side))
        };
        drawn.row(|name, width| {
            cell(name).map_or_else(Line::default, |(cell, side)| {
                filled(cell.line(cx, width), width, side)
            })
        })
    }
}
