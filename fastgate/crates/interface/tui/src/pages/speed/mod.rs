//! The Speed page: what is slow, and whether it gets slower. One row is one target, or one
//! check, with its usual time against the days before.

mod detail;
mod explain;
mod rows;
mod table;
#[cfg(test)]
mod tests;
mod tiles;

use crate::cx::{Cx, Gap};
use crate::pages::{Copied, Detail, Enter, Fixed, Page, PageModel, Room, Section, Tile};
use crate::say;
use crate::theme::Role;
use crate::widgets::wrapped;
use ratatui::text::Line;
use rows::Row;
use std::path::PathBuf;
use tiles::Sums;

struct Speed {
    rows: Vec<Row>,
    sums: Result<Sums, Gap>,
}

pub(crate) fn model(cx: &Cx<'_>) -> (Fixed, Box<dyn PageModel>) {
    let (rows, sums) = match cx.commands() {
        Ok(c) => (rows::rows(cx, c), Ok(tiles::sums(cx, c))),
        Err(gap) => (Vec::new(), Err(gap)),
    };
    let fixed = Fixed {
        items: rows.iter().map(rows::item).collect(),
        sorts: table::SORTS,
        words: explain::WORDS,
        about: explain::ABOUT,
    };
    (fixed, Box::new(Speed { rows, sums }))
}

impl PageModel for Speed {
    fn tiles(&self, cx: &Cx<'_>) -> Vec<Tile> {
        tiles::tiles(cx, &self.rows, &self.sums)
    }

    fn sections(&self, cx: &Cx<'_>) -> Vec<Section> {
        table::sections(cx, self.rows.iter().any(Row::is_test))
    }

    fn row(&self, cx: &Cx<'_>, at: usize, widths: &[u16]) -> Vec<Line<'static>> {
        table::cells(cx, &self.rows[at], widths)
    }

    fn empty(&self, cx: &Cx<'_>) -> Vec<Line<'static>> {
        if let Err(gap) = &self.sums {
            return say::unread(cx, gap);
        }
        let kept = cx.commands().is_ok_and(|c| !c.targets.is_empty());
        let text = if kept {
            let during = say::during(cx.scope.range);
            format!("No target ran {during}.")
        } else {
            "No target has run 3 times yet, so there is no usual time to compare with. \
             `fastgate run` in a project adds a run."
                .to_owned()
        };
        wrapped(cx.theme, Role::Text, &text, 76)
    }

    fn detail(&self, cx: &Cx<'_>, at: usize, room: Room) -> Detail {
        detail::detail(cx, &self.rows[at], room)
    }

    fn enter(&self, _: &Cx<'_>, at: Option<usize>) -> Enter {
        at.map_or(Enter::Nothing, |at| {
            let speed = &self.rows[at].speed;
            Enter::Go {
                page: Page::Runs,
                project: Some(speed.project.clone()),
                find: speed.target.clone(),
                row: None,
            }
        })
    }

    /// In the worktree that ran it last, because the command looks up the project of its folder.
    fn copy(&self, _: &Cx<'_>, at: usize) -> Copied {
        let row = &self.rows[at];
        let Some(text) = detail::command(row) else {
            return Copied::Nothing("A check has no tests to list.".into());
        };
        let last = row.last.as_ref();
        Copied::Text {
            text,
            folder: last.map(|l| PathBuf::from(&l.worktree)),
            note: last
                .is_none()
                .then(|| format!("Run it in a worktree of {}.", row.project)),
        }
    }

    fn explain(&self, cx: &Cx<'_>, at: Option<usize>) -> Vec<(String, String)> {
        at.map_or_else(Vec::new, |at| explain::explain(cx, &self.rows[at]))
    }
}
