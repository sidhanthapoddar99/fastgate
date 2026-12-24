//! The graph in columns from left to right: the scripts, the checks, the builds that served more
//! than one target and the tests, with a line from each to what stands behind it. A column that
//! the run has nothing for is left out.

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
    /// A place among the builds.
    build: Option<usize>,
    test: Option<Item>,
}

/// Which row each node stands in.
struct Rows<'a> {
    graph: &'a Graph,
    folded: &'a Folded,
    rows: Vec<Row>,
}

/// The rows of what set the end of the run, from what came first on.
#[derive(Debug, Clone, Copy, Default)]
struct Chain {
    /// The script, and the row of what it let start.
    script: Option<(usize, usize)>,
    /// The build, and the row of what took its tests from it.
    build: Option<(usize, usize)>,
}

impl<'a> Rows<'a> {
    /// What stands behind something has a row of its own, because its line passes the columns
    /// before it. The others fill the places that are left. Each script and each build stands
    /// beside the first that stands behind it.
    fn of(graph: &'a Graph, folded: &'a Folded) -> Self {
        let mut made = Self {
            graph,
            folded,
            rows: Vec::new(),
        };
        let joins = |item: &Item| {
            let build = folded.build(graph, *item);
            build.is_some() || !folded.behind(graph, *item).is_empty()
        };
        let (joined, free): (Vec<Item>, Vec<Item>) = folded.items.iter().partition(|i| joins(i));
        for item in &joined {
            let mut row = Row::default();
            *made.cell(&mut row, *item) = Some(*item);
            made.rows.push(row);
        }
        for build in &folded.builds {
            let mut items = joined.iter();
            let first = items.position(|item| folded.build(graph, *item) == Some(*build));
            let at = first.unwrap_or(made.rows.len());
            made.row(at).build = Some(*build);
        }
        let joined = made.rows.len();
        let mut next = 0;
        for script in &folded.scripts {
            let mut rows = made.rows.iter();
            let first = rows.position(|row| made.needs(row, *script));
            let at = first.unwrap_or(next).max(next);
            made.row(at).script = Some(*script);
            next = at + 1;
        }
        for item in free {
            let at = made.free(item, joined);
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

    /// The first row with room for `item`. In the first `joined` ones a line to a build or a test
    /// passes the column of the checks.
    fn free(&self, item: Item, joined: usize) -> usize {
        let is_test = self.folded.column(self.graph, item) == Column::Tests;
        let taken = |(at, row): (usize, &Row)| match is_test {
            true => row.test.is_some(),
            false => row.check.is_some() || at < joined,
        };
        let rows = self.rows.iter().enumerate();
        rows.map(taken).position(|t| !t).unwrap_or(self.rows.len())
    }

    /// The scripts that each thing in `row` stands right behind.
    fn before<'r>(&'r self, row: &Row) -> impl Iterator<Item = &'r [usize]> {
        let build = row.build.map(|at| self.graph.nodes[at].from.as_slice());
        let items = [row.check, row.test].into_iter().flatten();
        let items = items.map(|item| self.folded.behind(self.graph, item));
        items.chain(build).filter(|scripts| !scripts.is_empty())
    }

    fn needs(&self, row: &Row, script: usize) -> bool {
        self.before(row).any(|scripts| scripts.contains(&script))
    }

    /// The rows of everything that stands right behind `script`.
    fn needing(&self, script: usize) -> Vec<usize> {
        let rows = self.rows.iter().enumerate();
        rows.filter(|(_, row)| self.needs(row, script))
            .map(|(at, _)| at)
            .collect()
    }

    /// The build that the test in `row` stands behind.
    fn build_before(&self, row: &Row) -> Option<usize> {
        self.folded.build(self.graph, row.test?)
    }

    fn chain(&self) -> Chain {
        let Some(Last { node, build, after }) = self.graph.last else {
            return Chain::default();
        };
        let ends = |row: &Row| [row.check, row.test].contains(&Some(Item::Node(node)));
        let end = self.rows.iter().position(ends);
        let first = match build {
            Some(_) => self.rows.iter().position(|row| row.build == build),
            // No line goes from a script past the build to what took its tests from that.
            None => end.filter(|at| self.build_before(&self.rows[*at]).is_none()),
        };
        Chain {
            script: after.zip(first),
            build: build.zip(end),
        }
    }

    /// The lines from the scripts on.
    fn wires(&self) -> Wires {
        let scripts = &self.folded.scripts;
        let mut wires = Wires::new(self.rows.len(), scripts.len());
        let chain = self.chain().script;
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
            for from in self.before(row) {
                let from: Vec<usize> = from.iter().filter_map(place).collect();
                let heavy = chain.filter(|(_, row)| *row == at);
                let heavy = heavy.and_then(|(script, _)| place(&script));
                wires.lead(at, &from, heavy);
            }
        }
        wires
    }

    /// The lines from the builds to the tests. The tests of one build stand together, so all of the
    /// builds share one upright line.
    fn build_wires(&self) -> Wires {
        let lines = usize::from(!self.folded.builds.is_empty());
        let mut wires = Wires::new(self.rows.len(), lines);
        let chain = self.chain().build;
        for (from, row) in self.rows.iter().enumerate() {
            let Some(build) = row.build else { continue };
            let rows = self.rows.iter().enumerate();
            let to = rows.filter(|(_, row)| self.build_before(row) == Some(build));
            let to: Vec<usize> = to.map(|(at, _)| at).collect();
            let end = chain.filter(|(of, _)| *of == build).map(|(_, end)| end);
            if to.is_empty() {
                continue;
            }
            wires.upright((0, from), &to, end);
            wires.own(0, from, end.is_some());
            for at in to {
                wires.lead(at, &[0], end.filter(|end| *end == at).map(|_| 0));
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
    widths: [Widths; 4],
    /// Where each column starts.
    starts: [usize; 4],
    /// Where the lines of the scripts and those of the builds start.
    lines: [usize; 2],
    /// Whether there is room for how long each target built.
    phases: bool,
}

const COLUMNS: [Column; 4] = [
    Column::Scripts,
    Column::Checks,
    Column::Builds,
    Column::Tests,
];
const BUILDS: usize = 2;
const TESTS: usize = 3;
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

/// The cells of the lines behind `n` scripts or builds.
fn lines(n: usize) -> usize {
    match n {
        0 => 0,
        // One more cell leads into the lines, and one out of them.
        n => wires::width(n) + 2,
    }
}

impl Fit {
    /// How long a target built stands there only where nothing gives way for it.
    pub(super) fn of(sheet: &Sheet<'_>, width: usize) -> Option<Self> {
        let whole = Self::tried(&sheet.with_phases(true), width, &TRIES[..1]);
        let whole = whole.filter(|(_, cut)| !cut).map(|(fit, _)| fit);
        whole.or_else(|| Some(Self::tried(sheet, width, &TRIES)?.0))
    }

    /// The first of `tries` that fits, and whether the text of a test is cut in it.
    fn tried(
        sheet: &Sheet<'_>,
        width: usize,
        tries: &[(usize, usize, usize)],
    ) -> Option<(Self, bool)> {
        let (graph, folded) = (sheet.graph, sheet.folded);
        let alone = folded.scripts.iter().chain(&folded.builds);
        let alone = alone.map(|at| Item::Node(*at));
        let all: Vec<Item> = alone.chain(folded.items.iter().copied()).collect();
        let labels = COLUMNS.map(|column| {
            let of = all.iter().filter(|i| folded.column(graph, **i) == column);
            of.map(|item| Label::of(sheet, *item)).collect::<Vec<_>>()
        });
        let mut natural = labels.each_ref().map(|of| Widths::of(of.iter()));
        if graph.goes_on {
            natural[0] = natural[0].steady();
        }
        let after_scripts = lines(folded.scripts.len());
        let after_builds = lines(folded.builds.len().min(1));
        tries.iter().find_map(|(name, check, test)| {
            let says = [*check, *check, *check, *test];
            let widths = [0, 1, 2, 3].map(|at| natural[at].within(*name, says[at]));
            let cells = |at: usize| match labels[at].is_empty() {
                true => 0,
                false => widths[at].all(),
            };
            let checks = cells(0) + after_scripts;
            let builds = checks + cells(1);
            let tests = builds + cells(BUILDS) + after_builds;
            let fit = Self {
                widths,
                starts: [0, checks, builds, tests],
                lines: [cells(0), builds + cells(BUILDS)],
                phases: sheet.phases,
            };
            let cut = widths[TESTS] != natural[TESTS];
            (tests + cells(TESTS) <= width).then_some((fit, cut))
        })
    }

    /// The names of the columns, then the rows.
    pub(super) fn draw(&self, sheet: &Sheet<'_>, pen: &mut Pen) {
        let sheet = &sheet.with_phases(self.phases);
        let (t, graph, folded) = (sheet.cx.theme, sheet.graph, sheet.folded);
        let made = Rows::of(graph, folded);
        let has = |column: Column| match column {
            Column::Scripts => !folded.scripts.is_empty(),
            Column::Builds => !folded.builds.is_empty(),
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
        let (wires, from_builds) = (made.wires(), made.build_wires());
        for (at, row) in made.rows.iter().enumerate() {
            if let Some(script) = row.script {
                self.label(sheet, pen, 0, Item::Node(script));
            }
            if !folded.scripts.is_empty() {
                let out = drawn(sheet, pen, self.lines[0], wires.row(at));
                self.on(sheet, pen, out, row);
            }
            if let Some(check) = row.check {
                self.label(sheet, pen, 1, check);
            }
            if let Some(build) = row.build {
                self.label(sheet, pen, BUILDS, Item::Node(build));
            }
            if made.build_before(row).is_some() {
                drawn(sheet, pen, self.lines[1], from_builds.row(at));
            }
            if let Some(test) = row.test {
                self.label(sheet, pen, TESTS, test);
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

    /// The line of a script on past the columns that have nothing in this row, to a build or a
    /// test.
    fn on(&self, sheet: &Sheet<'_>, pen: &mut Pen, out: Weight, row: &Row) {
        let to = match row {
            Row { check: Some(_), .. } => return,
            Row { build: Some(_), .. } => BUILDS,
            Row { test: Some(_), .. } => TESTS,
            _ => return,
        };
        if out != Weight::None {
            let cells = self.starts[to].saturating_sub(self.starts[1]);
            pen.put(line(sheet, out, out.level().repeat(cells)));
        }
    }
}

/// Draws the lines of a row from the cell `at` on: what leads into them, their cells and what leads
/// out, whose weight it gives back.
fn drawn(
    sheet: &Sheet<'_>,
    pen: &mut Pen,
    at: usize,
    (cells, (into, out)): (&[wires::Cell], (Weight, Weight)),
) -> Weight {
    pen.to(at);
    pen.put(line(sheet, into, into.level().to_owned()));
    for cell in cells {
        let weight = Weight::of(cell.heavy());
        pen.put(line(sheet, weight, cell.sign().to_string()));
    }
    pen.put(line(sheet, out, out.level().to_owned()));
    out
}

fn line(sheet: &Sheet<'_>, weight: Weight, text: String) -> Span<'static> {
    let t = sheet.cx.theme;
    match weight {
        Weight::Heavy => Span::styled(text, t.bold()),
        _ => t.span(Role::Dim, text),
    }
}
