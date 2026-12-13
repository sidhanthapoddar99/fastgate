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
use crate::fmt;
use crate::pages::{Copied, Detail, Enter, Fixed, PageModel, Room, Section, Sort, Tile};
use crate::say::{list as and, unread};
use crate::theme::Role;
use columns::{ENDED, RUNNING, UNREAD, WAITING};
use fastgate_status::{CommandRun, Running, Waiting};
use ratatui::text::{Line, Span};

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

/// With the rows that go on, the table keeps at least this many lines for the runs that ended: a
/// blank one, the title, three rows and the count of the rest.
const KEPT: u16 = 6;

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

    fn row(&self, cx: &Cx<'_>, at: usize, widths: &[u16]) -> Vec<Line<'static>> {
        match self.at(cx, at) {
            Some(Row::Run(r)) => cells::run::cells(cx, r, &self.runs(cx), widths),
            Some(Row::Wait(w)) => cells::wait::cells(cx, w, widths),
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

    fn more(&self, _: &Cx<'_>, hidden: &[usize]) -> String {
        let of = |group: usize, word: &str| {
            let in_it = |at: &&usize| self.places.get(**at).is_some_and(|p| p.group() == group);
            let n = hidden.iter().filter(in_it).count();
            (n > 0).then(|| match n == hidden.len() {
                true => format!("all {word}"),
                false => format!("{} {word}", fmt::number(n as u64)),
            })
        };
        let said = [
            (RUNNING, "running"),
            (WAITING, "waiting"),
            (ENDED, "finished"),
        ];
        let said: Vec<String> = said.iter().filter_map(|(g, w)| of(*g, w)).collect();
        format!(", {}", and(&said))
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

    fn keeps(&self, cx: &Cx<'_>, free: u16) -> u16 {
        let live = [RUNNING, WAITING, UNREAD].map(|group| {
            let rows = self.places.iter().filter(|p| p.group() == group).count();
            // A head or a title, and a blank row before it.
            if rows > 0 { rows + 2 } else { 0 }
        });
        let live = u16::try_from(live.iter().sum::<usize>()).unwrap_or(u16::MAX);
        let wanted = chart::wanted(cx);
        let fits = live.saturating_add(KEPT).saturating_add(wanted) <= free;
        if fits { wanted } else { 0 }
    }

    /// The machine's last minutes. When the kept runs cannot be listed, why comes first.
    fn below(&self, cx: &Cx<'_>, room: Room) -> Vec<Line<'static>> {
        let mut lines = match cx.commands() {
            Ok(_) | Err(Gap::Reading) => Vec::new(),
            Err(gap) => unread(cx, &gap),
        };
        if !lines.is_empty() {
            lines.push(Line::default());
        }
        let rows = room.rows.saturating_sub(lines.len() as u16);
        lines.extend(chart::lines(cx, Room { rows, ..room }));
        lines
    }

    fn enter(&self, cx: &Cx<'_>, at: Option<usize>) -> Enter {
        let row = at.and_then(|at| self.at(cx, at));
        row.map_or(Enter::Nothing, |row| onward::enter(cx, row))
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

    fn explain(&self, cx: &Cx<'_>, at: Option<usize>) -> Vec<(String, String)> {
        explain::row(cx, at.and_then(|at| self.at(cx, at)))
    }
}

#[cfg(test)]
mod tests;
