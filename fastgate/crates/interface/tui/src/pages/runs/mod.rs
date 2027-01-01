//! The Runs page: what runs and waits now, and under it every command as one row, where its time
//! went, and how the range went as a whole.

mod detail;
mod explain;
mod live;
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
use live::Live;
use ratatui::text::Line;
use row::Row;

/// The two boxes.
const LIVE: usize = 0;
const ENDED: usize = 1;

const TITLE: &str = "Runs";

struct Runs {
    /// What runs and waits. Its rows are the page's first items.
    live: Live,
    /// The runs that ended, after them.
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
    let (live, mut items) = Live::of(cx);
    let window = window::current(cx);
    let paged = window.map(|w| Paged {
        from: live.rows,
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
    let (ended, rows): (Vec<Item>, Vec<Row>) = made.into_iter().unzip();
    items.extend(ended);
    let fixed = Fixed {
        items,
        sorts: window::SORTS,
        words: explain::WORDS,
        about: explain::ABOUT,
    };
    let runs = Runs {
        live,
        old: rows
            .iter()
            .any(|r| time.age(r.started_ms).is_some_and(|age| age > 6)),
        rows,
        paged,
        counted,
    };
    (fixed, Box::new(runs))
}

/// Whether the page would list a run that `find` looks for, among the runs the document holds.
pub(crate) fn any(cx: &Cx<'_>, find: &str) -> bool {
    let found = finds(find);
    let mut shown = cx.known_runs().filter(|run| row::shows(cx, run));
    shown.any(|run| found(&row::find(cx, run, &run_name(run))))
}

impl Runs {
    /// The run of an item with its row, made from this same document. `None` for what runs and
    /// waits.
    fn ended<'a>(&self, cx: &Cx<'a>, at: usize) -> Option<(&Row, &'a CommandRun)> {
        let row = self.rows.get(at.checked_sub(self.live.rows)?)?;
        let runs = match self.paged {
            Some(_) => window::current(cx)?.runs.as_slice(),
            None => cx.runs(),
        };
        Some((row, runs.get(row.at)?))
    }

    fn run<'a>(&self, cx: &Cx<'a>, at: usize) -> Option<&'a CommandRun> {
        self.ended(cx, at).map(|(_, run)| run)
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
        // In a short window the heads of the list right under it do for both boxes.
        let head = self.rows.is_empty() || !cx.short;
        vec![
            live::section(cx, self.old, head),
            Section::new(Some(TITLE.into()), true, row::columns(cx, self.old)),
        ]
    }

    /// The newest run that ended, so the selection stays when a run starts.
    fn lead_box(&self) -> Option<usize> {
        Some(ENDED)
    }

    fn row(&self, cx: &Cx<'_>, at: usize, drawn: Drawn<'_>) -> Vec<Line<'static>> {
        if self.live.at(at).is_some() {
            return self.live.cells(cx, at, drawn);
        }
        match self.ended(cx, at) {
            Some((row, run)) => row::cells(cx, row, run, drawn),
            None => vec![Line::default(); drawn.columns.len()],
        }
    }

    fn empty(&self, cx: &Cx<'_>) -> Vec<Line<'static>> {
        self.why_empty(cx, say::LINE)
    }

    /// Why no run that ended is listed, under what runs and waits.
    fn instead(&self, cx: &Cx<'_>) -> Option<Detail> {
        let found_none = self.paged.is_some_and(|p| p.total == 0 && p.all > 0);
        let width = cx.list.min(say::LINE);
        self.rows.is_empty().then(|| Detail {
            title: Line::raw(TITLE),
            lines: match found_none {
                true => wrapped(cx.theme, Role::Text, "No run that ended matches.", width),
                false => self.why_empty(cx, width),
            },
            ..Detail::default()
        })
    }

    fn paged(&self) -> Option<Paged> {
        self.paged
    }

    fn more(&self, _: &Cx<'_>, hidden: &[usize]) -> String {
        let ended = hidden.iter().any(|at| self.live.at(*at).is_none());
        let cut = self.cut().filter(|_| ended);
        cut.map_or_else(String::new, |cut| format!(", {cut}"))
    }

    fn tells_all(&self) -> bool {
        true
    }

    /// The bar of a row, part by part.
    fn tip(&self, cx: &Cx<'_>, at: usize, column: &str) -> Option<Tip> {
        let run = self.run(cx, at).filter(|_| column == row::BARS)?;
        crate::pages::ran::whole(run)
    }

    fn detail(&self, cx: &Cx<'_>, at: usize, room: Room) -> Detail {
        if let Some(now) = self.live.at(at) {
            return now.detail(cx, at, room);
        }
        match self.ended(cx, at) {
            Some((row, run)) => detail::detail(cx, row, run, (self.old, room)),
            None => Detail::default(),
        }
    }

    fn enter(&self, cx: &Cx<'_>, at: Option<usize>) -> Enter {
        let Some(at) = at else { return Enter::Nothing };
        if self.live.at(at).is_some() {
            return self.live.enter(cx, at);
        }
        let run = self.run(cx, at);
        run.map_or(Enter::Nothing, |run| Enter::Run(run.id.clone()))
    }

    fn copy(&self, cx: &Cx<'_>, at: usize) -> Copied {
        if let Some(now) = self.live.at(at) {
            return now.copy(cx, at);
        }
        let gone = || Copied::Nothing("This run is no longer in the list.".into());
        self.run(cx, at)
            .map_or_else(gone, |run| Copied::run(run, None))
    }

    fn run_id(&self, cx: &Cx<'_>, at: usize) -> Option<String> {
        match self.live.at(at) {
            Some(now) => now.run_id(cx, at),
            None => self.run(cx, at)?.short_id.clone(),
        }
    }

    fn explain(&self, cx: &Cx<'_>, at: Option<usize>) -> Vec<(String, String)> {
        let live = at.and_then(|at| self.live.at(at));
        let mut said = live.map_or_else(Vec::new, |now| now.explain(cx, at));
        let of_row = at.and_then(|at| self.ended(cx, at));
        said.extend(explain::explain(cx, of_row, &self.counted));
        said
    }
}

impl Runs {
    /// Why no run that ended is listed, in lines of at most `width` cells.
    fn why_empty(&self, cx: &Cx<'_>, width: u16) -> Vec<Line<'static>> {
        let said = |text: &str| wrapped(cx.theme, Role::Text, text, width);
        match cx.commands() {
            Err(gap) => say::unread_in(cx, &gap, width),
            Ok(c) => {
                let mut lines = said(&self.none(cx, c));
                if c.ahead > 0 {
                    lines.extend(said(&explain::ahead(c.ahead)));
                }
                lines
            }
        }
    }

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
