//! The Runs page: every command as one row, where its time went, and how the range went as a
//! whole.

mod detail;
mod explain;
mod row;
mod tiles;
pub(crate) mod window;

pub(super) use explain::ahead;
pub(super) use tiles::tiles;

use crate::app::listing::finds;
use crate::cx::Cx;
use crate::fmt;
use crate::model::runs::run_name;
use crate::model::totals::{Range, outcomes};
use crate::pages::said::Tip;
use crate::pages::{
    Copied, Detail, Drawn, Enter, Fixed, Item, PageModel, Paged, Room, Section, Tile,
};
use crate::say;
use crate::theme::Role;
use crate::widgets::wrapped;
use fastgate_status::{CommandRun, Commands};
use ratatui::text::Line;
use row::Row;

struct Runs {
    rows: Vec<Row>,
    /// The rows are a window the store read of the whole list, which it found and ordered.
    paged: Option<Paged>,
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
    /// Those of the project that the reader lists, of any time.
    listed: u64,
    /// The store reads the list in windows, so it has every run of the range.
    paged: bool,
}

impl Counted {
    /// Whether the list leaves out runs the key numbers count: the oldest, past the newest the
    /// document lists.
    fn cut(&self) -> bool {
        !self.paged && self.counted > self.shown
    }
}

pub(crate) fn model(cx: &Cx<'_>) -> (Fixed, Box<dyn PageModel>) {
    let window = window::current(cx);
    let paged = window.map(|w| Paged {
        total: usize::try_from(w.total).unwrap_or(usize::MAX),
        all: usize::try_from(w.all).unwrap_or(usize::MAX),
        offset: usize::try_from(w.offset).unwrap_or(usize::MAX),
    });
    let (made, counted) = match cx.commands() {
        Ok(c) => {
            let o = outcomes(c, cx.scope.project(), cx.range().window());
            let rows = match window {
                Some(w) => row::rows(cx, &w.runs, false),
                None => row::rows(cx, cx.runs(), true),
            };
            let counted = Counted {
                counted: o.runs() + o.interrupted,
                shown: paged.map_or(rows.len(), |p| p.total) as u64,
                listed: cx.runs().len() as u64,
                paged: paged.is_some(),
            };
            (rows, counted)
        }
        Err(_) => (Vec::new(), Counted::default()),
    };
    let time = &cx.facts.time;
    let (items, rows): (Vec<Item>, Vec<Row>) = made.into_iter().unzip();
    let fixed = Fixed {
        items,
        sorts: window::SORTS,
        words: explain::WORDS,
        about: explain::ABOUT,
    };
    let runs = Runs {
        old: rows
            .iter()
            .any(|r| time.age(r.started_ms).is_some_and(|age| age > 6)),
        rows,
        paged,
        counted,
    };
    (fixed, Box::new(runs))
}

/// Whether the page would list a run that `find` looks for, of the newest runs of every project.
pub(crate) fn any(cx: &Cx<'_>, find: &str) -> bool {
    let found = finds(find);
    let newest = cx.commands().map_or(&[][..], |c| &c.runs);
    let mut shown = newest.iter().filter(|run| row::shows(cx, run));
    shown.any(|run| found(&row::find(cx, run, &run_name(run))))
}

impl Runs {
    /// The run of a row. The rows were made from this same document.
    fn run<'a>(&self, cx: &Cx<'a>, at: usize) -> Option<&'a CommandRun> {
        let runs = match self.paged {
            Some(_) => window::current(cx)?.runs.as_slice(),
            None => cx.runs(),
        };
        runs.get(self.rows.get(at)?.at)
    }

    /// The newest commands are listed and every one is counted, so a full list says so.
    fn cut(&self) -> Option<String> {
        self.counted.cut().then(|| match self.rows.len() as u64 {
            1 => "only the newest is listed".into(),
            n => format!("the newest {} are listed", fmt::number(n)),
        })
    }
}

impl PageModel for Runs {
    fn tiles(&self, cx: &Cx<'_>) -> Vec<Tile> {
        tiles::tiles(cx)
    }

    fn sections(&self, cx: &Cx<'_>) -> Vec<Section> {
        vec![Section::new(
            Some("Runs".into()),
            true,
            row::columns(cx, self.old),
        )]
    }

    fn row(&self, cx: &Cx<'_>, at: usize, drawn: Drawn<'_>) -> Vec<Line<'static>> {
        match self.run(cx, at) {
            Some(run) => row::cells(cx, &self.rows[at], run, drawn),
            None => vec![Line::default(); drawn.columns.len()],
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

    fn paged(&self) -> Option<Paged> {
        self.paged
    }

    fn more(&self, _: &Cx<'_>, _: &[usize]) -> String {
        self.cut()
            .map_or_else(String::new, |cut| format!(", {cut}"))
    }

    fn tells_all(&self) -> bool {
        true
    }

    /// The bar of a row, part by part.
    fn tip(&self, cx: &Cx<'_>, at: usize, column: &str) -> Option<Tip> {
        let run = self.run(cx, at).filter(|_| row::BARS.contains(&column))?;
        crate::pages::ran::whole(run)
    }

    fn detail(&self, cx: &Cx<'_>, at: usize, room: Room) -> Detail {
        match self.run(cx, at) {
            Some(run) => detail::detail(cx, &self.rows[at], run, (self.old, room)),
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

    fn run_id(&self, cx: &Cx<'_>, at: usize) -> Option<String> {
        self.run(cx, at)?.short_id.clone()
    }

    fn explain(&self, cx: &Cx<'_>, at: Option<usize>) -> Vec<(String, String)> {
        let of_row = at.and_then(|at| Some((&self.rows[at], self.run(cx, at)?)));
        explain::explain(cx, of_row, &self.counted)
    }
}

impl Runs {
    /// Why the list is empty although the runs were read.
    fn none(&self, cx: &Cx<'_>, c: &Commands) -> String {
        let of = cx.scope.project();
        let of = of.map_or_else(String::new, |id| {
            format!(" of {}", cx.facts.names.project(id))
        });
        let when = say::during(cx.range());
        if !cx.runs_listed_here() {
            return format!("Reading the runs{of}…");
        }
        match self.counted.counted {
            0 if c.kept == 0 && of.is_empty() => {
                "No run is kept yet. `fastgate run` in a project starts one.".to_owned()
            }
            0 => {
                let wider = match cx.range() {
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

/// The cells inside its box the list needs to stand beside the detail.
pub(super) fn least_list() -> u16 {
    row::least()
}

#[cfg(test)]
mod tests;
