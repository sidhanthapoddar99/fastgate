//! The graph as a tree, where the columns do not fit: under each script the builds and what else
//! needs it, under each build the tests it served, then what needs none. What needs more than one
//! script stands under the last of them and names the others.

use super::Sheet;
use super::fold::{Folded, Item};
use super::label::{Label, Widths};
use super::pen::{Pen, Place};
use super::wires::{Cell, Weight};
use crate::model::graph::{Graph, Last};
use crate::theme::Role;
use ratatui::text::Span;

/// A line of the tree.
struct Row {
    item: Item,
    /// The signs before it, one for each thing it stands under, and whether they are heavy.
    branches: Vec<Cell>,
}

/// The cells of a branch.
const BRANCH: usize = 1;

fn rows(graph: &Graph, folded: &Folded) -> Vec<Row> {
    let tree = Tree { graph, folded };
    let mut rows = Vec::new();
    for script in &folded.scripts {
        rows.extend(tree.with_all_under(Item::Node(*script)));
    }
    let builds = folded.builds.iter().map(|at| Item::Node(*at));
    for item in builds.chain(folded.items.iter().copied()) {
        if tree.above(item).is_none() {
            rows.extend(tree.with_all_under(item));
        }
    }
    rows
}

struct Tree<'a> {
    graph: &'a Graph,
    folded: &'a Folded,
}

impl Tree<'_> {
    /// What `item` stands right under.
    fn above(&self, item: Item) -> Option<usize> {
        let scripts = self.folded.behind(self.graph, item);
        let build = self.folded.build(self.graph, item);
        build.or_else(|| scripts.iter().max().copied())
    }

    /// Whether what stands under `above` led to the end of the run through `item`.
    fn is_chain(&self, above: usize, item: Item) -> bool {
        let Some(Last { node, build, after }) = self.graph.last else {
            return false;
        };
        let ends = item == Item::Node(node);
        match build {
            Some(build) if above == build => ends,
            Some(build) => after == Some(above) && item == Item::Node(build),
            None => after == Some(above) && ends,
        }
    }

    /// `item`, and below it what stands under it.
    fn with_all_under(&self, item: Item) -> Vec<Row> {
        let mut rows = vec![Row {
            item,
            branches: Vec::new(),
        }];
        let Item::Node(above) = item else { return rows };
        let builds = self.folded.builds.iter().map(|at| Item::Node(*at));
        let under = builds.chain(self.folded.items.iter().copied());
        let under: Vec<Item> = under
            .filter(|item| self.above(*item) == Some(above))
            .collect();
        let chain = under.iter().position(|item| self.is_chain(above, *item));
        for (at, item) in under.iter().enumerate() {
            let is_last = at + 1 == under.len();
            let on = match is_last {
                true => Weight::None,
                false => Weight::of(chain.is_some_and(|end| at < end)),
            };
            let first = Cell {
                up: Weight::of(chain.is_some_and(|end| at <= end)),
                down: on,
                left: Weight::None,
                right: Weight::of(chain == Some(at)),
            };
            let past = Cell {
                up: on,
                down: on,
                ..Cell::default()
            };
            for (n, row) in self.with_all_under(*item).into_iter().enumerate() {
                let branch = if n == 0 { first } else { past };
                rows.push(Row {
                    item: row.item,
                    branches: std::iter::once(branch).chain(row.branches).collect(),
                });
            }
        }
        rows
    }
}

pub(super) fn height(graph: &Graph, folded: &Folded) -> usize {
    rows(graph, folded).len()
}

/// How long a target built stands there only where nothing gives way for it.
pub(super) fn draw(sheet: &Sheet<'_>, width: usize, pen: &mut Pen) {
    if !lined(&sheet.with_phases(true), width, pen, true) {
        lined(sheet, width, pen, false);
    }
}

/// Draws the lines, or none where they are to be `whole` and are not. Says whether it did.
fn lined(sheet: &Sheet<'_>, width: usize, pen: &mut Pen, whole: bool) -> bool {
    let t = sheet.cx.theme;
    let labels = rows(sheet.graph, sheet.folded).into_iter().map(|row| {
        let mut label = Label::of(sheet, row.item);
        if let Some(more) = others(sheet, &row) {
            let said = [std::mem::take(&mut label.says), more];
            let said = said.into_iter().filter(|part| !part.is_empty());
            label.says = said.collect::<Vec<_>>().join(", ");
        }
        (row, label)
    });
    let labels: Vec<(Row, Label)> = labels.collect();
    // One without a branch keeps the cells of the others, so that all times stand alike.
    let levels = labels.iter().map(|(row, _)| row.branches.len()).max();
    let levels = levels.unwrap_or(0).max(1);
    let natural = Widths::of(labels.iter().map(|(_, label)| label));
    let widths = within(natural, width.saturating_sub(levels * (1 + BRANCH)));
    if whole && widths != natural {
        return false;
    }
    for (row, label) in labels {
        let mut own = widths;
        own.name += (levels - row.branches.len()) * (1 + BRANCH);
        for branch in &row.branches {
            let sign = format!(" {}", branch.sign());
            pen.put(match branch.heavy() {
                true => Span::styled(sign, t.bold()),
                false => t.span(Role::Dim, sign),
            });
        }
        pen.place(Place::Item(row.item), label.spans(t, own));
        pen.end();
    }
    true
}

/// The scripts it needs beside the one it stands under.
fn others(sheet: &Sheet<'_>, row: &Row) -> Option<String> {
    let from = match row.item {
        Item::Node(at) if sheet.folded.builds.contains(&at) => &sheet.graph.nodes[at].from,
        item => sheet.folded.behind(sheet.graph, item),
    };
    let under = from.iter().max();
    let names = from.iter().filter(|at| Some(*at) != under);
    let names: Vec<&str> = names
        .map(|at| sheet.graph.nodes[*at].name.as_str())
        .collect();
    (!names.is_empty()).then(|| format!("also needs {}", names.join(", ")))
}

/// The parts of a label in so many cells. The name gives way last.
fn within(natural: Widths, room: usize) -> Widths {
    let without = |says: usize| Widths { says, ..natural }.all();
    let says = (0..=natural.says).rev().find(|says| without(*says) <= room);
    // Fewer than this say nothing.
    const LEAST: usize = 8;
    let says = says
        .filter(|says| *says >= LEAST.min(natural.says))
        .unwrap_or(0);
    let widths = Widths { says, ..natural };
    let over = widths.all().saturating_sub(room);
    Widths {
        name: natural.name.saturating_sub(over),
        ..widths
    }
}
