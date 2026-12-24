//! The graph as a tree, where the columns do not fit: under each script what needs it, then what
//! needs none. What needs more than one stands under the last of them and names the others.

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
    /// The signs before it, where it stands under a script, and whether they are heavy.
    branch: Option<Cell>,
}

/// The cells of a branch.
const BRANCH: usize = 1;

fn rows(graph: &Graph, folded: &Folded) -> Vec<Row> {
    let mut rows = Vec::new();
    for script in &folded.scripts {
        rows.push(Row {
            item: Item::Node(*script),
            branch: None,
        });
        let under = |item: &&Item| folded.from(graph, **item).iter().max() == Some(script);
        let under: Vec<Item> = folded.items.iter().filter(under).copied().collect();
        let ends = match graph.last {
            Some(Last { node, after }) if after == Some(*script) => {
                under.iter().position(|item| *item == Item::Node(node))
            }
            _ => None,
        };
        for (at, item) in under.iter().enumerate() {
            let is_last = at + 1 == under.len();
            let branch = Cell {
                up: Weight::of(ends.is_some_and(|end| at <= end)),
                down: match is_last {
                    true => Weight::None,
                    false => Weight::of(ends.is_some_and(|end| at < end)),
                },
                left: Weight::None,
                right: Weight::of(ends == Some(at)),
            };
            rows.push(Row {
                item: *item,
                branch: Some(branch),
            });
        }
    }
    let free = folded.items.iter();
    let free = free.filter(|item| folded.from(graph, **item).is_empty());
    rows.extend(free.map(|item| Row {
        item: *item,
        branch: None,
    }));
    rows
}

pub(super) fn height(graph: &Graph, folded: &Folded) -> usize {
    rows(graph, folded).len()
}

pub(super) fn draw(sheet: &Sheet<'_>, width: usize, pen: &mut Pen) {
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
    let widths = within(Widths::of(labels.iter().map(|(_, label)| label)), width);
    for (row, label) in labels {
        let mut own = widths;
        match row.branch {
            Some(branch) => {
                let sign = format!(" {}", branch.sign());
                pen.put(match branch.heavy() {
                    true => Span::styled(sign, t.bold()),
                    false => t.span(Role::Dim, sign),
                });
            }
            // It keeps the cells of the branches, so that all names after them stand alike.
            None => own.name += 1 + BRANCH,
        }
        pen.place(Place::Item(row.item), label.spans(t, own));
        pen.end();
    }
}

/// The scripts it needs beside the one it stands under.
fn others(sheet: &Sheet<'_>, row: &Row) -> Option<String> {
    row.branch?;
    let from = sheet.folded.from(sheet.graph, row.item);
    let under = from.iter().max();
    let names = from.iter().filter(|at| Some(*at) != under);
    let names: Vec<&str> = names
        .map(|at| sheet.graph.nodes[*at].name.as_str())
        .collect();
    (!names.is_empty()).then(|| format!("also needs {}", names.join(", ")))
}

/// The parts of a line in so many cells. The name gives way last.
fn within(natural: Widths, width: usize) -> Widths {
    let room = width.saturating_sub(1 + BRANCH);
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
