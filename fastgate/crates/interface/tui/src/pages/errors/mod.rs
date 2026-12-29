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
use crate::model::causes::{CauseRow, cause_rows};
use crate::pages::{Copied, Detail, Drawn, Enter, Fixed, PageModel, Room, Section, Sort, Tile};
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

pub(in crate::pages) struct Errors {
    rows: Vec<Row>,
    sums: Result<Sums, Gap>,
    /// Older causes can be missing from the document.
    capped: bool,
}

pub(crate) fn model(cx: &Cx<'_>) -> (Fixed, Box<dyn PageModel>) {
    let errors = Errors::read(cx);
    let fixed = Fixed {
        items: errors.rows.iter().map(|row| row::item(cx, row)).collect(),
        sorts: SORTS,
        words: explain::WORDS,
        about: explain::ABOUT,
    };
    (fixed, Box::new(errors))
}

impl Errors {
    /// Of the open project, or of every one.
    pub(in crate::pages) fn read(cx: &Cx<'_>) -> Self {
        let commands = cx.commands();
        Self {
            rows: commands
                .as_ref()
                .map_or_else(|_| Vec::new(), |c| rows(cx, c)),
            capped: commands.as_ref().is_ok_and(|c| c.causes.len() >= CAUSES),
            sums: commands.map(|c| tiles::sums(cx, c)),
        }
    }

    pub(in crate::pages) fn numbers(&self, cx: &Cx<'_>) -> Vec<Tile> {
        tiles::tiles(cx, self)
    }

    /// Each cause, and whether today is the first time that it was met.
    pub(in crate::pages) fn causes(&self) -> impl Iterator<Item = (&CauseRow, bool)> {
        self.rows.iter().map(|row| (&row.cause, row.fresh))
    }

    /// What the list lacks, when older causes are left out of it.
    pub(in crate::pages) fn cut(&self) -> Option<(String, String)> {
        self.capped.then(explain::cut)
    }
}

/// What was met in the range, and whatever still fails: a person who looks at today alone must
/// not miss what broke yesterday, and the count in the page bar has it too.
fn rows(cx: &Cx<'_>, c: &Commands) -> Vec<Row> {
    let window = cx.range().window();
    let causes = c.causes.iter().filter(|cause| cx.shows(&cause.project));
    let rows = cause_rows(causes)
        .into_iter()
        .map(|cause| row::row(cx, c, cause));
    let shown = |row: &Row| {
        let age = cx.facts.time.age(row.cause.newest().last_ms);
        row.is_now() || age.is_none_or(|age| window.holds(age))
    };
    rows.filter(shown).collect()
}

impl PageModel for Errors {
    fn tiles(&self, cx: &Cx<'_>) -> Vec<Tile> {
        self.numbers(cx)
    }

    fn sections(&self, cx: &Cx<'_>) -> Vec<Section> {
        table::sections(cx, &self.rows)
    }

    fn row(&self, cx: &Cx<'_>, at: usize, drawn: Drawn<'_>) -> Vec<Line<'static>> {
        table::cells(cx, &self.rows[at], drawn)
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
        let during = say::during(cx.range());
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
