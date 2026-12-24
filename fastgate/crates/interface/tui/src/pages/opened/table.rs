//! The table under the bars of a run: what the time of each target went into and what it used, and
//! the same of the run itself. Its heading has the colours of the bars, so it is their legend.

mod cells;
mod tell;
mod view;

use super::timebox::Drawn;
use crate::app::opened::Spot;
use crate::cx::Cx;
use crate::fmt;
use crate::pages::Side;
use crate::theme::{Activity, Role, Theme};
use crate::widgets::{filled, legend};
use cells::{NUMBERS, Told, note, notes_of_run, numbers};
use ratatui::text::{Line, Span};
pub(super) use tell::tip;
pub(super) use view::{View, needs};

/// The mark of the row in view, and the space after it.
const MARK: usize = 2;
/// The least that a name takes, so that `whole run` fits. With no room for more, a long name is
/// cut.
const NAME: usize = 10;
const NOTE: &str = "Note";
/// The places among the numbers of those that can give way.
const OTHERS: usize = 4;
const TOTAL: usize = 5;
const MEMORY: usize = 6;
const WRITTEN: usize = 7;

/// The edge above, the heading, the rows in view, the edge below and the run itself.
pub(super) fn lines(
    cx: &Cx<'_>,
    drawn: &Drawn<'_>,
    (view, width): (&View, u16),
) -> Vec<Line<'static>> {
    let t = cx.theme;
    let table = Table {
        t,
        drawn,
        average: average(drawn),
        columns: Columns::of(t, view.all(), drawn, width.into()),
    };
    let (above, below) = view.hidden();
    let mut lines = vec![rule(t, (above, "above"), width), table.head()];
    lines.extend(view.in_view().iter().map(|spot| table.row(*spot)));
    lines.push(rule(t, (below, "below"), width));
    lines.push(table.row(Spot::Whole));
    lines
}

/// Whether the memory of each target is its average. Runs before that was kept have only the most
/// that each took.
fn average(drawn: &Drawn<'_>) -> bool {
    let mut targets = drawn.run.targets.iter();
    targets.any(|t| t.average_bytes.is_some())
}

/// What stands between the table and its neighbours: a line across the box, or in its place how many
/// rows are out of view on that side. No line has words in it.
fn rule(t: &Theme, (hidden, side): (usize, &str), width: u16) -> Line<'static> {
    let text = match hidden {
        0 => "─".repeat(width.into()),
        n => format!("  {n} more {side}"),
    };
    Line::from(t.span(Role::Dim, text))
}

struct Table<'a> {
    t: &'a Theme,
    drawn: &'a Drawn<'a>,
    average: bool,
    columns: Columns,
}

impl Table<'_> {
    fn head(&self) -> Line<'static> {
        let c = &self.columns;
        let dim = |text: &str| Line::from(self.t.span(Role::Dim, text.to_owned()));
        let numbers = heads(self.t, c.busy, self.average);
        let note = c.note.map(|_| dim(NOTE));
        self.line(Span::raw("  "), dim("Targets"), numbers, note)
    }

    fn row(&self, spot: Spot) -> Line<'static> {
        let t = self.t;
        let marked = self.drawn.shown == Some(spot);
        let mark = match marked {
            true => t.span(Role::Accent, "▌ "),
            false => Span::raw("  "),
        };
        let name = name_of(spot, self.drawn).to_owned();
        let name = match marked {
            true => Span::styled(name, t.bold()),
            false => Span::raw(name),
        };
        let told = numbers(self.drawn, spot, self.average);
        let told = told.map(|n: Told| Line::from(n.span(t)));
        let note = self.columns.note.and_then(|room| match spot {
            Spot::Target(at) => {
                let (role, texts) = note(self.drawn.run, &self.drawn.targets[at])?;
                let mut texts = texts.into_iter();
                let fits = texts.find(|text| fmt::cells(text) <= room);
                fits.map(|text| (role, text))
            }
            Spot::Whole => {
                let mut notes = notes_of_run(self.drawn.run).into_iter();
                let fits = notes.find(|text| fmt::cells(text) <= room);
                fits.map(|text| (Role::Dim, text))
            }
        });
        let note = note.map(|(role, text)| Line::from(t.span(role, text)));
        self.line(mark, name.into(), told, note)
    }

    fn line(
        &self,
        mark: Span<'static>,
        name: Line<'static>,
        numbers: [Line<'static>; NUMBERS],
        note: Option<Line<'static>>,
    ) -> Line<'static> {
        let c = &self.columns;
        let gap = || Span::raw(" ".repeat(c.gap));
        let mut line = Line::from(mark);
        line.extend(filled(name, cells(c.name), Side::Left).spans);
        for (number, width) in numbers.into_iter().zip(c.numbers) {
            // A column that gave way has no space of its own either.
            if let Some(width) = width {
                line.push_span(gap());
                line.extend(filled(number, cells(width), Side::Right).spans);
            }
        }
        if let Some(note) = note {
            line.push_span(gap());
            line.extend(note.spans);
        }
        line
    }
}

fn cells(n: usize) -> u16 {
    u16::try_from(n).unwrap_or(u16::MAX)
}

fn name_of<'a>(spot: Spot, drawn: &Drawn<'a>) -> &'a str {
    match spot {
        Spot::Target(at) => drawn.targets[at].name,
        Spot::Whole => "whole run",
    }
}

/// The heading of each number. Those of the times are the legend of the bars.
fn heads(t: &Theme, busy: &str, average: bool) -> [Line<'static>; NUMBERS] {
    let dim = |text: &str| Line::from(t.span(Role::Dim, text.to_owned()));
    let [wait, build, test, others] = Activity::ALL.map(|a| Line::from(legend::entry(t, a)));
    let memory = if average { "Memory" } else { "Most mem" };
    [
        dim(busy),
        wait,
        build,
        test,
        others,
        dim("Total"),
        dim(memory),
        dim("Written"),
    ]
}

/// How wide each column is, the same for every row, in view or not.
#[derive(Clone, Copy)]
struct Columns {
    /// Between two columns.
    gap: usize,
    name: usize,
    busy: &'static str,
    /// `None`: the column gave way.
    numbers: [Option<usize>; NUMBERS],
    /// The room for a note, when there is something to note and room for the longest one.
    note: Option<usize>,
}

/// What gives way as the room gets less, in this order: how the busy threads are named and the
/// space between the columns, then the total, which stands beside each bar too, then what was
/// written, then the memory and the other time. The mouse over a row says all of it.
const STEPS: [(&str, usize, &[usize]); 9] = [
    ("Busy threads", 3, &[]),
    ("Busy threads", 2, &[]),
    ("Threads", 2, &[]),
    ("Threads", 1, &[]),
    ("Threads", 2, &[TOTAL]),
    ("Threads", 1, &[TOTAL]),
    ("Threads", 1, &[TOTAL, WRITTEN]),
    ("Threads", 1, &[TOTAL, WRITTEN, MEMORY]),
    ("Threads", 1, &[TOTAL, WRITTEN, MEMORY, OTHERS]),
];

impl Columns {
    /// The first step that has room for the notes, or else for the numbers alone. A long
    /// name is cut before any but the total gives way.
    fn of(t: &Theme, spots: &[Spot], drawn: &Drawn<'_>, width: usize) -> Self {
        let names = spots.iter().chain([&Spot::Whole]);
        let longest = names.map(|spot| fmt::cells(name_of(*spot, drawn))).max();
        // A long name leaves the most of the line to the numbers.
        let longest = longest.unwrap_or(0).min(width / 3);
        let steps = STEPS.map(|step| Self::step(t, step, (spots, drawn)));
        let free = |c: &Self| width.checked_sub(c.taken());
        let roomy = |c: &&Self| c.gap > 1 && c.numbers.iter().all(Option::is_some);
        let noted = |note: usize| {
            steps.iter().filter(roomy).find_map(|c| {
                let room = free(c)?.checked_sub(longest + c.gap)?;
                (room >= note).then_some(Self {
                    name: longest,
                    note: Some(room),
                    ..*c
                })
            })
        };
        if let Some(columns) = notes(drawn).into_iter().find_map(noted) {
            return columns;
        }
        let least = |c: &&Self| match c.numbers[TOTAL] {
            Some(_) => longest,
            None => longest.min(NAME),
        };
        let fits = steps.iter().find(|c| free(c) >= Some(least(c)));
        let columns = fits.unwrap_or(&steps[STEPS.len() - 1]);
        Self {
            name: free(columns).unwrap_or(0).min(longest),
            ..*columns
        }
    }

    fn step(
        t: &Theme,
        (busy, gap, gone): (&'static str, usize, &[usize]),
        (spots, drawn): (&[Spot], &Drawn<'_>),
    ) -> Self {
        let average = average(drawn);
        let mut widths = heads(t, busy, average).map(|head| head.width());
        for spot in spots.iter().chain([&Spot::Whole]) {
            for (width, told) in widths.iter_mut().zip(numbers(drawn, *spot, average)) {
                *width = told.span(t).width().max(*width);
            }
        }
        let mut at = 0..NUMBERS;
        let numbers = widths.map(|width| at.next().filter(|at| !gone.contains(at)).map(|_| width));
        Self {
            gap,
            name: 0,
            busy,
            numbers,
            note: None,
        }
    }

    /// The cells of the mark and of every number.
    fn taken(&self) -> usize {
        let numbers = self.numbers.iter().flatten();
        MARK + numbers.map(|cells| cells + self.gap).sum::<usize>()
    }
}

/// The cells that the notes need: of the targets the longest, first in more words and then in
/// fewer, and where none has one, those of the run from the whole of it to the least.
fn notes(drawn: &Drawn<'_>) -> Vec<usize> {
    let targets = drawn.targets.iter();
    let told: Vec<_> = targets.filter_map(|of| note(drawn.run, of)).collect();
    let longest = |pick: fn(&Vec<String>) -> Option<&String>| {
        let texts = told.iter().filter_map(|(_, texts)| pick(texts));
        texts.map(|text| fmt::cells(text)).max()
    };
    let (more, fewer) = (longest(|t| t.first()), longest(|t| t.last()));
    match told.is_empty() {
        false => more.into_iter().chain(fewer).collect(),
        true => {
            let run = notes_of_run(drawn.run);
            run.iter().map(|text| fmt::cells(text)).collect()
        }
    }
}
