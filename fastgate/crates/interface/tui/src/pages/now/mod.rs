//! The Now page: what runs, how far each run is, what waits and why, what ended last, and how busy
//! the machine is. It is the page that stays open, so nothing on it moves unless something happened.

mod cells;
mod chart;
mod columns;
mod explain;
mod list;
mod live;
mod onward;
mod row;
mod say;
mod tiles;

use crate::cx::{Cx, Gap};
use crate::pages::{Copied, Detail, Drawn, Enter, Fixed, PageModel, Room, Section, Sort, Tile};
use crate::say::unread;
use crate::theme::Role;
use columns::{ENDED, RUNNING, UNREAD, WAITING};
use fastgate_status::{CommandRun, Running, Waiting};
use ratatui::text::{Line, Span};
use std::cell::RefCell;
use std::collections::BTreeMap;

/// A row as its place in the document's own lists. The page is made again with every document, so
/// the places stay right.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Run(usize),
    Wait(usize),
    /// What runs is not known.
    Unread,
    Ended(usize),
}

impl Place {
    /// The section it stands in.
    fn group(self) -> usize {
        match self {
            Self::Run(_) => RUNNING,
            Self::Wait(_) => WAITING,
            Self::Unread => UNREAD,
            Self::Ended(_) => ENDED,
        }
    }
}

/// A row with what the document says of it.
#[derive(Clone, Copy)]
enum Row<'a> {
    Run(&'a Running),
    Wait(&'a Waiting),
    Unread(&'a str),
    Ended(&'a CommandRun),
}

struct Now {
    /// Only a selected live row needs the Runs page to find its destination. A new document
    /// or filter replaces this model, so its item indices stay valid while the clock ticks.
    destinations: RefCell<BTreeMap<usize, Enter>>,
    places: Vec<Place>,
    lead: usize,
    /// Why the queue is not there, when it is not just empty.
    gap: Option<Gap>,
}

const SORTS: &[Sort] = &[Sort::up("Project"), Sort::up("Target"), Sort::down("Left")];

pub(crate) fn model(cx: &Cx<'_>) -> (Fixed, Box<dyn PageModel>) {
    let (mut places, gap) = match cx.queue() {
        Ok(q) => (list::live(cx, q), None),
        Err(Gap::Nothing(_)) => (Vec::new(), None),
        Err(Gap::Reading) => (Vec::new(), Some(Gap::Reading)),
        Err(gap) => (vec![Place::Unread], Some(gap)),
    };
    places.extend(list::finished(cx));
    let mut now = Now {
        destinations: RefCell::default(),
        lead: 0,
        places,
        gap,
    };
    let items = (0..now.places.len())
        .filter_map(|at| Some(list::item(cx, now.places[at].group(), now.at(cx, at)?)));
    let fixed = Fixed {
        items: items.collect(),
        sorts: SORTS,
        words: explain::WORDS,
        about: explain::ABOUT,
    };
    let waits = |p: &Place| matches!(p, Place::Wait(_));
    // Runs past their time come first in the table, so row 0 is one of them when there is any.
    now.lead = now.places.iter().position(waits).unwrap_or(0);
    (fixed, Box::new(now))
}

impl Now {
    fn at<'a>(&'a self, cx: &Cx<'a>, at: usize) -> Option<Row<'a>> {
        match *self.places.get(at)? {
            Place::Run(at) => cx.queue().ok()?.running.get(at).map(Row::Run),
            Place::Wait(at) => cx.queue().ok()?.waiting.get(at).map(Row::Wait),
            Place::Unread => self.gap.as_ref().map(|gap| Row::Unread(gap.why())),
            Place::Ended(at) => cx.commands().ok()?.runs.get(at).map(Row::Ended),
        }
    }

    /// Whether this section has a row.
    fn has(&self, group: usize) -> bool {
        self.places.iter().any(|p| p.group() == group)
    }

    fn runs<'a>(&'a self, cx: &Cx<'a>) -> Vec<&'a Running> {
        let rows = (0..self.places.len()).filter_map(|at| self.at(cx, at));
        rows.filter_map(|row| match row {
            Row::Run(r) => Some(r),
            _ => None,
        })
        .collect()
    }

    fn waits<'a>(&'a self, cx: &Cx<'a>) -> Vec<&'a Waiting> {
        let rows = (0..self.places.len()).filter_map(|at| self.at(cx, at));
        rows.filter_map(|row| match row {
            Row::Wait(w) => Some(w),
            _ => None,
        })
        .collect()
    }
}

impl PageModel for Now {
    fn lead(&self) -> usize {
        self.lead
    }

    fn tiles(&self, cx: &Cx<'_>) -> Vec<Tile> {
        tiles::all(cx, &self.runs(cx), &self.waits(cx), self.gap.as_ref())
    }

    fn sections(&self, cx: &Cx<'_>) -> Vec<Section> {
        columns::sections(self, cx)
    }

    fn row(&self, cx: &Cx<'_>, at: usize, drawn: Drawn<'_>) -> Vec<Line<'static>> {
        match self.at(cx, at) {
            Some(Row::Run(r)) => cells::run::cells(cx, r, &self.runs(cx), drawn.widths),
            Some(Row::Wait(w)) => cells::wait::cells(cx, w, drawn.widths),
            Some(Row::Ended(r)) => cells::ended(cx, r),
            Some(Row::Unread(why)) => {
                let text = format!("? {why}");
                vec![Line::from(cx.theme.span(Role::Text, text))]
            }
            None => Vec::new(),
        }
    }

    /// Nothing runs, and no run has ended yet.
    fn empty(&self, cx: &Cx<'_>) -> Vec<Line<'static>> {
        let t = cx.theme;
        if let Some(gap) = &self.gap {
            return unread(cx, gap);
        }
        let start = vec![
            t.span(Role::Text, "Start one with  "),
            Span::styled("fastgate run", t.bold()),
        ];
        vec![Line::raw(columns::nothing(cx)), Line::from(start)]
    }

    fn tells_all(&self) -> bool {
        true
    }

    fn detail(&self, cx: &Cx<'_>, at: usize, room: Room) -> Detail {
        match self.at(cx, at) {
            Some(Row::Run(r)) => row::run::detail(cx, r, room),
            Some(Row::Wait(w)) => row::wait::detail(cx, w, room),
            Some(Row::Ended(r)) => row::ended::detail(cx, r, room),
            Some(Row::Unread(why)) => row::ended::unread(cx, why, room),
            None => Detail::default(),
        }
    }

    /// Why the runs that ended are not listed, while the queue's rows are.
    fn instead(&self, cx: &Cx<'_>) -> Option<Detail> {
        let gap = cx.commands().err().filter(|g| *g != Gap::Reading)?;
        Some(Detail {
            title: Line::raw("Last finished"),
            right: Line::default(),
            lines: unread(cx, &gap),
            hints: Vec::new(),
        })
    }

    /// The machine's last minutes.
    fn below(&self, cx: &Cx<'_>, room: Room) -> Option<Detail> {
        chart::boxed(cx, room)
    }

    fn below_rows(&self, cx: &Cx<'_>) -> u16 {
        chart::rows(cx)
    }

    fn enter(&self, cx: &Cx<'_>, at: Option<usize>) -> Enter {
        let Some(at) = at else { return Enter::Nothing };
        match self.at(cx, at) {
            Some(row @ (Row::Run(_) | Row::Wait(_))) => self
                .destinations
                .borrow_mut()
                .entry(at)
                .or_insert_with(|| onward::enter(cx, row))
                .clone(),
            Some(row) => onward::enter(cx, row),
            None => Enter::Nothing,
        }
    }

    fn copy(&self, cx: &Cx<'_>, at: usize) -> Copied {
        let text = match self.at(cx, at) {
            Some(Row::Ended(r)) => return Copied::run(r, None),
            Some(Row::Wait(w)) => row::wait::command(w),
            _ => row::ended::QUEUE.into(),
        };
        Copied::Text {
            text,
            folder: None,
            note: None,
        }
    }

    fn run_id(&self, cx: &Cx<'_>, at: usize) -> Option<String> {
        match self.at(cx, at)? {
            Row::Ended(r) => r.short_id.clone(),
            _ => None,
        }
    }

    fn explain(&self, cx: &Cx<'_>, at: Option<usize>) -> Vec<(String, String)> {
        explain::row(cx, at.and_then(|at| self.at(cx, at)))
    }
}

#[cfg(test)]
mod tests;
