//! The Errors page: what fails, how often, and since when. One row is one cause, or one broken
//! file that stops several targets. What fails now stands first.

mod detail;
mod explain;
mod row;
mod table;
/// The cells inside its box the list needs to stand beside the detail.
pub(super) fn least_list() -> u16 {
    table::least()
}

#[cfg(test)]
mod tests;
mod tiles;

use crate::cx::{Cx, Gap};
use crate::fmt;
use crate::model::causes::cause_rows;
use crate::pages::{
    Copied, Detail, Drawn, Enter, Fixed, Item, PageModel, Room, Section, Sort, Tile,
};
use crate::say;
use crate::theme::Role;
use crate::widgets::wrapped;
use fastgate_status::{CAUSES, CauseState, Commands};
use ratatui::text::Line;
use row::Row;
use tiles::Sums;

const SORTS: &[Sort] = &[
    Sort::up("Now"),
    Sort::down("Since"),
    Sort::up("Where"),
    Sort::down(table::RUNS),
    Sort::down("Last"),
];

struct Errors {
    rows: Vec<Row>,
    sums: Result<Sums, Gap>,
    /// Older causes can be missing from the document.
    capped: bool,
    /// The rows name more than one project, so each row names its own.
    several: bool,
}

pub(crate) fn model(cx: &Cx<'_>) -> (Fixed, Box<dyn PageModel>) {
    let (items, rows) = cx.commands().map(|c| read(cx, c)).unwrap_or_default();
    let fixed = Fixed {
        items,
        sorts: SORTS,
        words: explain::WORDS,
        about: explain::ABOUT,
    };
    let first = rows.first().map(|row| &row.cause.newest().project);
    let several = rows
        .iter()
        .any(|row| Some(&row.cause.newest().project) != first);
    let errors = Errors {
        several,
        rows,
        sums: cx.commands().map(|c| tiles::sums(cx, c)),
        capped: cx.commands().is_ok_and(|c| c.causes.len() >= CAUSES),
    };
    (fixed, Box::new(errors))
}

/// What was met in the range, and whatever still fails: a person who looks at today alone must
/// not miss what broke yesterday, and the count in the page bar has it too.
fn read(cx: &Cx<'_>, c: &Commands) -> (Vec<Item>, Vec<Row>) {
    let window = cx.scope.range.window();
    let causes = c.causes.iter().filter(|cause| cx.shows(&cause.project));
    let (mut items, mut rows) = (Vec::new(), Vec::new());
    for cause in cause_rows(causes) {
        let row = row::row(cx, c, cause);
        let age = cx.facts.time.age(row.cause.newest().last_ms);
        if row.is_now() || age.is_none_or(|age| window.holds(age)) {
            items.push(row::item(cx, &row));
            rows.push(row);
        }
    }
    (items, rows)
}

impl PageModel for Errors {
    fn tiles(&self, cx: &Cx<'_>) -> Vec<Tile> {
        tiles::tiles(cx, self)
    }

    fn sections(&self, cx: &Cx<'_>) -> Vec<Section> {
        table::sections(cx, &self.rows, self.several)
    }

    fn row(&self, cx: &Cx<'_>, at: usize, drawn: Drawn<'_>) -> Vec<Line<'static>> {
        table::cells(cx, &self.rows[at], drawn, self.several)
    }

    fn run_id(&self, _: &Cx<'_>, at: usize) -> Option<String> {
        let last = self.rows[at].cause.newest().last.as_ref();
        last.and_then(|by| by.short_id.clone())
    }

    fn empty(&self, cx: &Cx<'_>) -> Vec<Line<'static>> {
        let sums = match &self.sums {
            Ok(sums) => sums.now,
            Err(gap) => return say::unread(cx, gap),
        };
        let during = say::during(cx.scope.range);
        let runs = |n| fmt::count(n, "run", "runs");
        let text = match (sums.runs(), sums.failed + sums.not_run) {
            (0, _) => format!("No run {during}. Start one with `fastgate run` in a project."),
            (all, 0) => format!("Nothing failed {during}. {} passed.", runs(all)),
            (_, failed) => format!(
                "{} did not pass {during}, and no cause of it is kept. Runs has them.",
                runs(failed)
            ),
        };
        wrapped(cx.theme, Role::Text, &text, cx.wide.clamp(20, 76))
    }

    fn more(&self, _: &Cx<'_>, hidden: &[usize]) -> String {
        let passes = |at: &usize| self.rows[*at].cause.now() == CauseState::Passes;
        let mut text = String::new();
        if hidden.iter().all(passes) {
            text.push_str(", all passing now");
        }
        if self.capped {
            text.push_str(&format!(", the newest {CAUSES} causes are listed"));
        }
        text
    }

    fn tells_all(&self) -> bool {
        true
    }

    fn detail(&self, cx: &Cx<'_>, at: usize, room: Room) -> Detail {
        detail::detail(cx, &self.rows[at], room)
    }

    fn enter(&self, _: &Cx<'_>, at: Option<usize>) -> Enter {
        at.map_or(Enter::Nothing, |at| {
            let newest = self.rows[at].cause.newest();
            Enter::Cause {
                project: newest.project.clone(),
                key: newest.key.clone(),
            }
        })
    }

    fn copy(&self, _: &Cx<'_>, at: usize) -> Copied {
        Copied::cause(self.rows[at].cause.newest())
    }

    fn linked_run(&self, cx: &Cx<'_>, at: usize) -> Option<String> {
        detail::newest_run(cx, &self.rows[at]).map(|run| run.id.clone())
    }

    fn explain(&self, cx: &Cx<'_>, at: Option<usize>) -> Vec<(String, String)> {
        at.map_or_else(Vec::new, |at| {
            explain::explain(cx, &self.rows[at], self.capped)
        })
    }
}
