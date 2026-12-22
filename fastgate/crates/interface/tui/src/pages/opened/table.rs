//! The table under the bars of an opened run: what the time of each target went into, and of the
//! run itself. Its heading has the colours of the bars, so it is their legend.

mod cells;
mod tell;
mod view;

use crate::app::opened::{OpenTarget, Opened, Spot};
use crate::cx::Cx;
use crate::fmt;
use crate::pages::Side;
use crate::theme::{Activity, Role, Theme};
use crate::widgets::{filled, legend};
use cells::{Told, note, numbers};
use fastgate_status::CommandRun;
use ratatui::text::{Line, Span};
pub(super) use tell::tip;
pub(super) use view::{View, needs};

/// The mark of the row in view, and the space after it.
const MARK: usize = 2;
/// The least that a number takes, so that `unknown` fits.
const NUMBER: usize = 7;
const TOTAL: &str = "Total";
const NOTE: &str = "Note";

/// The rule, the heading, the rows in view, a rule and the run itself.
pub(super) fn lines(
    cx: &Cx<'_>,
    opened: &Opened,
    run: &CommandRun,
    (view, width): (&View, u16),
) -> Vec<Line<'static>> {
    let t = cx.theme;
    let targets = opened.targets();
    let table = Table {
        t,
        run,
        columns: Columns::of(t, view.all(), &targets, width.into()),
        targets: &targets,
        shown: opened.shown(),
    };
    let (above, below) = view.hidden();
    let mut lines = vec![rule(t, (above, "above"), width), table.head()];
    lines.extend(view.in_view().iter().map(|spot| table.row(*spot)));
    lines.push(rule(t, (below, "below"), width));
    lines.push(table.row(Spot::Whole));
    lines
}

/// A line across the box, which says how many rows are out of view on its side.
fn rule(t: &Theme, (hidden, side): (usize, &str), width: u16) -> Line<'static> {
    let said = match hidden {
        0 => String::new(),
        n => format!(" {n} more {side} "),
    };
    let rest = usize::from(width).saturating_sub(2 + fmt::cells(&said));
    Line::from(t.span(Role::Dim, format!("──{said}{}", "─".repeat(rest))))
}

struct Table<'a> {
    t: &'a Theme,
    run: &'a CommandRun,
    targets: &'a [OpenTarget<'a>],
    shown: Spot,
    columns: Columns,
}

impl Table<'_> {
    fn head(&self) -> Line<'static> {
        let c = &self.columns;
        let dim = |text: &str| Line::from(self.t.span(Role::Dim, text.to_owned()));
        let parts = Activity::ALL.map(|a| Line::from(legend::entry(self.t, a)));
        let numbers = [dim(c.busy)].into_iter().chain(parts).chain([dim(TOTAL)]);
        let note = c.note.then(|| dim(NOTE));
        self.line(Span::raw("  "), dim("Targets"), numbers, note)
    }

    fn row(&self, spot: Spot) -> Line<'static> {
        let t = self.t;
        let marked = spot == self.shown;
        let mark = match marked {
            true => t.span(Role::Accent, "▌ "),
            false => Span::raw("  "),
        };
        let name = self.columns.name_of(spot, self.targets);
        let name = match spot {
            _ if marked => Span::styled(name, t.bold()),
            Spot::Startup | Spot::Finishing => t.span(Role::Dim, name),
            Spot::Target(_) | Spot::Whole => Span::raw(name),
        };
        let told = numbers(self.run, self.targets, spot).map(|n: Told| Line::from(n.span(t)));
        let note = match spot {
            Spot::Target(at) => note(&self.targets[at]),
            _ => None,
        };
        let note = note.filter(|_| self.columns.note);
        let note = note.map(|(role, text)| Line::from(t.span(role, text)));
        self.line(mark, name.into(), told, note)
    }

    fn line(
        &self,
        mark: Span<'static>,
        name: Line<'static>,
        numbers: impl IntoIterator<Item = Line<'static>>,
        note: Option<Line<'static>>,
    ) -> Line<'static> {
        let c = &self.columns;
        let gap = || Span::raw(" ".repeat(c.gap));
        let mut line = Line::from(mark);
        line.extend(filled(name, cells(c.name), Side::Left).spans);
        for (number, width) in numbers.into_iter().zip(c.numbers) {
            line.push_span(gap());
            line.extend(filled(number, cells(width), Side::Right).spans);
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

/// How wide each column is, the same for every row, in view or not.
#[derive(Clone, Copy)]
struct Columns {
    /// Between two columns.
    gap: usize,
    startup: &'static str,
    name: usize,
    busy: &'static str,
    numbers: [usize; 6],
    /// Whether there is something to note and room for the longest note.
    note: bool,
}

/// What the columns give up as the room gets less: how they name fastgate's start and the busy
/// threads, and the space between them.
const STEPS: [(&str, &str, usize); 5] = [
    ("startup (fastgate)", "Busy threads", 3),
    ("startup (fastgate)", "Busy threads", 2),
    ("startup (fastgate)", "Threads", 2),
    ("startup", "Threads", 2),
    ("startup", "Threads", 1),
];

impl Columns {
    /// The first step that has room for the longest note, or else for the numbers alone.
    fn of(t: &Theme, spots: &[Spot], targets: &[OpenTarget<'_>], width: usize) -> Self {
        let notes = targets.iter().filter_map(note);
        let note = notes.map(|(_, text)| fmt::cells(&text)).max().unwrap_or(0);
        let steps = STEPS.map(|step| Self::step(t, step, (spots, targets), width));
        let mut noted = steps.into_iter().filter(|_| note > 0);
        if let Some(columns) = noted.find(|c| c.taken() + c.gap + note <= width) {
            return Self {
                note: true,
                ..columns
            };
        }
        let fits = steps.into_iter().find(|c| c.taken() <= width);
        let columns = fits.unwrap_or(steps[STEPS.len() - 1]);
        let over = columns.taken().saturating_sub(width);
        Self {
            name: columns.name.saturating_sub(over),
            ..columns
        }
    }

    fn step(
        t: &Theme,
        (startup, busy, gap): (&'static str, &'static str, usize),
        (spots, targets): (&[Spot], &[OpenTarget<'_>]),
        width: usize,
    ) -> Self {
        let entry = |a| legend::entry(t, a).iter().map(Span::width).sum();
        let [wait, build, test, others] = Activity::ALL.map(|a| NUMBER.max(entry(a)));
        let columns = Self {
            gap,
            startup,
            name: 0,
            busy,
            numbers: [fmt::cells(busy), wait, build, test, others, NUMBER],
            note: false,
        };
        let rows = spots.iter().chain([&Spot::Whole]);
        let longest = rows.map(|spot| fmt::cells(&columns.name_of(*spot, targets)));
        Self {
            // A long name gives way to the numbers.
            name: longest.max().unwrap_or(0).min(width / 3),
            ..columns
        }
    }

    /// The cells of every column but the note.
    fn taken(&self) -> usize {
        let numbers: usize = self.numbers.iter().map(|cells| cells + self.gap).sum();
        MARK + self.name + numbers
    }

    fn name_of(&self, spot: Spot, targets: &[OpenTarget<'_>]) -> String {
        match spot {
            Spot::Startup => self.startup.to_owned(),
            Spot::Target(at) => targets[at].name.to_owned(),
            Spot::Finishing => "finishing".to_owned(),
            Spot::Whole => "aggregate".to_owned(),
        }
    }
}
