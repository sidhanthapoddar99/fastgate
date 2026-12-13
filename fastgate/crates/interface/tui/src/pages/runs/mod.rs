//! The Runs page: every command as one row, where its time went, and how the range went as a
//! whole.

mod detail;
mod explain;
mod row;
mod tiles;

use crate::cx::{Cx, Width};
use crate::fmt;
use crate::model::runs::runs_uncounted;
use crate::model::totals::{Range, outcomes};
use crate::pages::{Copied, Detail, Enter, Fixed, Item, PageModel, Room, Section, Sort, Tile};
use crate::say;
use crate::theme::{Phase, Role};
use crate::widgets::wrapped;
use fastgate_status::{CommandRun, Commands};
use ratatui::text::{Line, Span};
use row::Row;

struct Runs {
    rows: Vec<Row>,
    /// Some rows are older than a week, so their times need the date as well.
    old: bool,
    counted: Counted,
}

/// How many runs there are, by where they are counted.
#[derive(Default)]
struct Counted {
    /// Those that the key numbers count in the range, the stopped ones included.
    counted: u64,
    /// The rows.
    shown: u64,
    /// The rows from before the key numbers begin.
    older: u64,
    /// Those that the document lists, of every project and time.
    listed: u64,
}

/// `87 runs from before 00:17 are not counted`. `None` when every row is.
fn older(cx: &Cx<'_>, n: u64) -> Option<String> {
    let before = cx.commands().ok()?.oldest_ms;
    let before = before.map_or_else(String::new, |ms| {
        format!(" from before {}", say::moment(&cx.facts.time, ms))
    });
    let are = if n == 1 { "is" } else { "are" };
    (n > 0).then(|| format!("{}{before} {are} not counted", fmt::count(n, "run", "runs")))
}

const SORTS: &[Sort] = &[
    Sort::down("Started"),
    Sort::up("Project"),
    Sort::up("What ran"),
    Sort::down("Whole time"),
    Sort::down("Wrote"),
];

pub(crate) fn model(cx: &Cx<'_>) -> (Fixed, Box<dyn PageModel>) {
    let (made, counted) = match cx.commands() {
        Ok(c) => {
            let o = outcomes(c, cx.scope.project.as_deref(), cx.scope.range.window());
            let rows = row::rows(cx, c);
            let counted = Counted {
                counted: o.runs() + o.interrupted,
                shown: rows.len() as u64,
                older: runs_uncounted(cx, c),
                listed: c.runs.len() as u64,
            };
            (rows, counted)
        }
        Err(_) => (Vec::new(), Counted::default()),
    };
    let time = &cx.facts.time;
    let (items, rows): (Vec<Item>, Vec<Row>) = made.into_iter().unzip();
    let fixed = Fixed {
        items,
        sorts: SORTS,
        words: explain::WORDS,
        about: explain::ABOUT,
    };
    let runs = Runs {
        old: rows
            .iter()
            .any(|r| time.age(r.started_ms).is_some_and(|age| age > 6)),
        rows,
        counted,
    };
    (fixed, Box::new(runs))
}

impl Runs {
    /// The run of a row. The rows were made from this same document.
    fn run<'a>(&self, cx: &Cx<'a>, at: usize) -> Option<&'a CommandRun> {
        cx.commands().ok()?.runs.get(self.rows.get(at)?.at)
    }

    /// The newest commands are listed and every one is counted, so a full list says so.
    fn cut(&self) -> Option<String> {
        (self.counted.counted > self.counted.shown).then(|| match self.rows.len() as u64 {
            1 => "only the newest is listed".into(),
            n => format!("the newest {} are listed", fmt::number(n)),
        })
    }
}

impl PageModel for Runs {
    fn tiles(&self, cx: &Cx<'_>) -> Vec<Tile> {
        tiles::tiles(cx, self.counted.older)
    }

    /// The legend of the bars, and how much of the range the list holds.
    fn intro(&self, cx: &Cx<'_>) -> Option<Line<'static>> {
        let t = cx.theme;
        if cx.width == Width::Compact || self.rows.is_empty() {
            return None;
        }
        let mut line = Line::default();
        for phase in Phase::ALL {
            if !line.spans.is_empty() {
                line.push_span(Span::raw("   "));
            }
            line.push_span(Span::styled(phase.glyph(), t.phase(phase)));
            line.push_span(t.span(Role::Dim, format!(" {}", phase.words())));
        }
        if let Some(cut) = older(cx, self.counted.older).or_else(|| self.cut()) {
            line.push_span(t.span(Role::Dim, format!("   {cut}")));
        }
        Some(line)
    }

    fn sections(&self, cx: &Cx<'_>) -> Vec<Section> {
        vec![Section::list(row::columns(cx.width, self.old))]
    }

    fn row(&self, cx: &Cx<'_>, at: usize, widths: &[u16]) -> Vec<Line<'static>> {
        match self.run(cx, at) {
            Some(run) => row::cells(cx, &self.rows[at], run, widths),
            None => vec![Line::default(); widths.len()],
        }
    }

    fn empty(&self, cx: &Cx<'_>) -> Vec<Line<'static>> {
        let said = |text: &str| wrapped(cx.theme, Role::Text, text, 76);
        match cx.commands() {
            Err(gap) => say::unread(cx, &gap),
            Ok(c) => {
                let mut lines = said(&self.none(cx, c));
                if c.ahead > 0 {
                    lines.extend(said(&explain::ahead(c.ahead)));
                }
                lines
            }
        }
    }

    fn more(&self, cx: &Cx<'_>, _: &[usize]) -> String {
        // Wider windows say it over the list.
        let older = older(cx, self.counted.older).filter(|_| cx.width == Width::Compact);
        older
            .or_else(|| self.cut())
            .map_or_else(String::new, |cut| format!(", {cut}"))
    }

    fn detail(&self, cx: &Cx<'_>, at: usize, room: Room) -> Detail {
        match self.run(cx, at) {
            Some(run) => detail::detail(cx, &self.rows[at], run, room),
            None => Detail::default(),
        }
    }

    fn enter(&self, cx: &Cx<'_>, at: Option<usize>) -> Enter {
        let run = at.and_then(|at| self.run(cx, at));
        run.map_or(Enter::Nothing, |run| Enter::Run(run.id.clone()))
    }

    fn copy(&self, cx: &Cx<'_>, at: usize) -> Copied {
        let gone = || Copied::Nothing("This run is no longer in the list.".into());
        self.run(cx, at)
            .map_or_else(gone, |run| Copied::run(run, None))
    }

    fn explain(&self, cx: &Cx<'_>, at: Option<usize>) -> Vec<(String, String)> {
        let of_row = at.and_then(|at| Some((&self.rows[at], self.run(cx, at)?)));
        explain::explain(cx, of_row, &self.counted)
    }
}

impl Runs {
    /// Why the list is empty although the runs were read.
    fn none(&self, cx: &Cx<'_>, c: &Commands) -> String {
        let of = cx.scope.project.as_deref();
        let of = of.map_or_else(String::new, |id| {
            format!(" of {}", cx.facts.names.project(id))
        });
        let when = say::during(cx.scope.range);
        match self.counted.counted {
            0 if c.kept == 0 && of.is_empty() => {
                "No run is kept yet. `fastgate run` in a project starts one.".to_owned()
            }
            0 => {
                let wider = match cx.scope.range {
                    Range::Month => "",
                    _ => " t widens the range.",
                };
                format!("No run{of} {when}.{wider} `fastgate run` starts one.")
            }
            n => format!(
                "{}{of} {when}, but none is among the newest {} that are listed.",
                fmt::count(n, "run", "runs"),
                fmt::number(self.counted.listed)
            ),
        }
    }
}

#[cfg(test)]
mod tests;
