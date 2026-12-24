//! The graph in columns from left to right: the scripts, the checks and the tests, with a line
//! from each script to what needs it. A column that the run has nothing for is left out.

use super::Sheet;
use super::fold::{Folded, Item};
use super::label::{Label, Widths};
use super::pen::{Pen, Place};
use super::wires::{self, Weight, Wires};
use crate::model::graph::{Column, Graph, Last};
use crate::theme::Role;
use ratatui::text::Span;

/// One row of the picture.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Row {
    /// A place among the scripts.
    script: Option<usize>,
    check: Option<Item>,
    test: Option<Item>,
}

/// Which row each node stands in.
struct Rows<'a> {
    graph: &'a Graph,
    folded: &'a Folded,
    rows: Vec<Row>,
}

impl<'a> Rows<'a> {
    /// What needs a script has a row of its own, because its line passes the columns before it.
    /// The others fill the places that are left. Each script stands beside the first that needs it.
    fn of(graph: &'a Graph, folded: &'a Folded) -> Self {
        let mut made = Self {
            graph,
            folded,
            rows: Vec::new(),
        };
        let needs = |item: &Item| !folded.from(graph, *item).is_empty();
        let (joined, free): (Vec<Item>, Vec<Item>) = folded.items.iter().partition(|i| needs(i));
        for item in &joined {
            let mut row = Row::default();
            *made.cell(&mut row, *item) = Some(*item);
            made.rows.push(row);
        }
        let mut next = 0;
        for script in &folded.scripts {
            let first = joined
                .iter()
                .position(|item| folded.from(graph, *item).contains(script));
            let at = first.unwrap_or(next).max(next);
            made.row(at).script = Some(*script);
            next = at + 1;
        }
        for item in free {
            let at = made.free(item, joined.len());
            let mut row = *made.row(at);
            *made.cell(&mut row, item) = Some(item);
            made.rows[at] = row;
        }
        made
    }

    fn row(&mut self, at: usize) -> &mut Row {
        if self.rows.len() <= at {
            self.rows.resize(at + 1, Row::default());
        }
        &mut self.rows[at]
    }

    fn cell<'r>(&self, row: &'r mut Row, item: Item) -> &'r mut Option<Item> {
        match self.folded.column(self.graph, item) {
            Column::Tests => &mut row.test,
            _ => &mut row.check,
        }
    }

    /// The first row with room for `item`. In the first `joined` ones a line to a test passes the
    /// column of the checks.
    fn free(&self, item: Item, joined: usize) -> usize {
        let is_test = self.folded.column(self.graph, item) == Column::Tests;
        let taken = |(at, row): (usize, &Row)| match is_test {
            true => row.test.is_some(),
            false => row.check.is_some() || at < joined,
        };
        let rows = self.rows.iter().enumerate();
        rows.map(taken).position(|t| !t).unwrap_or(self.rows.len())
    }

    /// The rows of everything that needs `script`.
    fn needing(&self, script: usize) -> Vec<usize> {
        let rows = self.rows.iter().enumerate();
        let needs = |item: Option<Item>| {
            item.is_some_and(|item| self.folded.from(self.graph, item).contains(&script))
        };
        rows.filter(|(_, row)| needs(row.check) || needs(row.test))
            .map(|(at, _)| at)
            .collect()
    }

    /// The script and the row of what it let set the end of the run.
    fn chain(&self) -> Option<(usize, usize)> {
        let Last { node, after } = self.graph.last?;
        let ends = |row: &Row| [row.check, row.test].contains(&Some(Item::Node(node)));
        Some((after?, self.rows.iter().position(ends)?))
    }

    fn wires(&self) -> Wires {
        let scripts = &self.folded.scripts;
        let mut wires = Wires::new(self.rows.len(), scripts.len());
        let chain = self.chain();
        let heavy = |script: usize| chain.filter(|(of, _)| *of == script).map(|(_, row)| row);
        let place = |script: &usize| scripts.iter().position(|at| at == script);
        let drawn = self.rows.iter().enumerate();
        let drawn = drawn.filter_map(|(at, row)| Some((at, row.script?)));
        let drawn: Vec<(usize, usize)> = drawn.collect();
        for (row, script) in &drawn {
            let to = self.needing(*script);
            if let Some(at) = place(script).filter(|_| !to.is_empty()) {
                wires.upright((at, *row), &to, heavy(*script));
            }
        }
        for (row, script) in &drawn {
            if let Some(at) = place(script).filter(|_| !self.needing(*script).is_empty()) {
                wires.own(at, *row, heavy(*script).is_some());
            }
        }
        for (at, row) in self.rows.iter().enumerate() {
            for item in [row.check, row.test].into_iter().flatten() {
                let from = self.folded.from(self.graph, item);
                let from: Vec<usize> = from.iter().filter_map(place).collect();
                let heavy = chain.filter(|(_, row)| *row == at);
                let heavy = heavy.and_then(|(script, _)| place(&script));
                wires.lead(at, &from, heavy);
            }
        }
        wires
    }
}

/// The rows it takes without its head.
pub(super) fn height(graph: &Graph, folded: &Folded) -> usize {
    Rows::of(graph, folded).rows.len()
}

/// The widths of the columns in `width` cells. `None`: they do not fit, so the graph is a tree.
pub(super) struct Fit {
    widths: [Widths; 3],
    /// Where each column and the lines start.
    starts: [usize; 3],
    lines: usize,
}

const COLUMNS: [Column; 3] = [Column::Scripts, Column::Checks, Column::Tests];
/// The most cells of a name and of what a node says, for the checks and for the tests, from the
/// roomiest to the tightest. What a check says stands under the mouse too, so it gives way first.
const TRIES: [(usize, usize, usize); 6] = [
    (36, 30, 40),
    (28, 24, 30),
    (24, 0, 30),
    (20, 0, 24),
    (16, 0, 20),
    (14, 0, 16),
];

impl Fit {
    pub(super) fn of(sheet: &Sheet<'_>, width: usize) -> Option<Self> {
        let graph = sheet.graph;
        let scripts = sheet.folded.scripts.iter().map(|at| Item::Node(*at));
        let all: Vec<Item> = scripts.chain(sheet.folded.items.iter().copied()).collect();
        let labels = COLUMNS.map(|column| {
            let of = all
                .iter()
                .filter(|i| sheet.folded.column(graph, **i) == column);
            of.map(|item| Label::of(sheet, *item)).collect::<Vec<_>>()
        });
        let mut natural = [0, 1, 2].map(|at| Widths::of(labels[at].iter()));
        if graph.goes_on {
            natural[0] = natural[0].steady();
        }
        let lines = match labels[0].len() {
            0 => 0,
            // One more cell leads into the lines, and one out of them.
            n => wires::width(n) + 2,
        };
        TRIES.into_iter().find_map(|(name, check, test)| {
            let widths = [
                natural[0].within(name, check),
                natural[1].within(name, check),
                natural[2].within(name, test),
            ];
            let cells = |at: usize| match labels[at].is_empty() {
                true => 0,
                false => widths[at].all(),
            };
            let starts = [0, cells(0) + lines, cells(0) + lines + cells(1)];
            (starts[2] + cells(2) <= width).then_some(Self {
                widths,
                starts,
                lines: cells(0),
            })
        })
    }

    /// The names of the columns, then the rows.
    pub(super) fn draw(&self, sheet: &Sheet<'_>, pen: &mut Pen) {
        let (t, graph, folded) = (sheet.cx.theme, sheet.graph, sheet.folded);
        let made = Rows::of(graph, folded);
        let has = |column: Column| match column {
            Column::Scripts => !folded.scripts.is_empty(),
            _ => folded
                .items
                .iter()
                .any(|i| folded.column(graph, *i) == column),
        };
        for (column, start) in COLUMNS.into_iter().zip(self.starts) {
            if has(column) {
                pen.to(start + 1);
                pen.put(t.span(Role::Dim, column.name()));
            }
        }
        pen.end();
        let wires = made.wires();
        for (at, row) in made.rows.iter().enumerate() {
            if let Some(script) = row.script {
                self.label(sheet, pen, 0, Item::Node(script));
            }
            if !folded.scripts.is_empty() {
                self.lines(sheet, pen, wires.row(at), row);
            }
            for (column, item) in [(1, row.check), (2, row.test)] {
                if let Some(item) = item {
                    self.label(sheet, pen, column, item);
                }
            }
            pen.end();
        }
    }

    fn label(&self, sheet: &Sheet<'_>, pen: &mut Pen, column: usize, item: Item) {
        pen.to(self.starts[column]);
        let label = Label::of(sheet, item);
        pen.place(
            Place::Item(item),
            label.spans(sheet.cx.theme, self.widths[column]),
        );
    }

    /// The lines of a row: from its script, between the scripts and the rest, and on past the
    /// column of the checks to a test.
    fn lines(
        &self,
        sheet: &Sheet<'_>,
        pen: &mut Pen,
        (cells, (into, out)): (&[wires::Cell], (Weight, Weight)),
        row: &Row,
    ) {
        let t = sheet.cx.theme;
        let line = |weight: Weight, text: String| match weight {
            Weight::Heavy => Span::styled(text, t.bold()),
            _ => t.span(Role::Dim, text),
        };
        pen.to(self.lines);
        pen.put(line(into, into.level().to_owned()));
        for cell in cells {
            let weight = Weight::of(cell.heavy());
            pen.put(line(weight, cell.sign().to_string()));
        }
        pen.put(line(out, out.level().to_owned()));
        if out != Weight::None && row.check.is_none() && row.test.is_some() {
            let cells = self.starts[2].saturating_sub(self.starts[1]);
            pen.put(line(out, out.level().repeat(cells)));
        }
    }
}
