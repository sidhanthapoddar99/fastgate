//! A node as text: its sign, its name, what it came to and its time.

use super::Sheet;
use super::fold::{Fold, Item};
use crate::fmt;
use crate::model::graph::{Column, Graph, Node, State};
use crate::theme::{Role, Theme};
use ratatui::text::Span;

/// What stands after what set the end of the run.
pub(super) const LAST: &str = "◂";

pub(super) struct Label {
    sign: &'static str,
    role: Role,
    pub(super) name: String,
    pub(super) says: String,
    pub(super) time: String,
    last: bool,
    /// A line of several nodes, or of one that needs no look.
    quiet: bool,
}

/// The cells of each part, the same for every label of a column.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Widths {
    pub(super) name: usize,
    pub(super) says: usize,
    pub(super) time: usize,
}

impl Widths {
    /// Wide enough for all of `labels`. What one without a time says runs on where a time would
    /// stand.
    pub(super) fn of<'a>(labels: impl Iterator<Item = &'a Label> + Clone) -> Self {
        let widest = |cells: fn(&Label) -> usize| labels.clone().map(cells).max().unwrap_or(0);
        let time = widest(|label| fmt::cells(&label.time));
        let says = |timed: bool| {
            let of = labels
                .clone()
                .filter(|label| label.time.is_empty() != timed);
            of.map(|label| fmt::cells(&label.says)).max().unwrap_or(0)
        };
        Self {
            name: widest(|label| fmt::cells(&label.name)),
            says: says(true).max(says(false).saturating_sub(part(time))),
            time,
        }
    }

    /// With the name and what it says cut to so many cells.
    pub(super) fn within(self, name: usize, says: usize) -> Self {
        Self {
            name: self.name.min(name),
            says: self.says.min(says),
            time: self.time,
        }
    }

    /// With room for the times to come, so that the columns after it keep their place as they grow.
    pub(super) fn steady(self) -> Self {
        const GROWS: usize = 10;
        Self {
            time: self.time.max(GROWS),
            ..self
        }
    }

    /// The cells after the name.
    fn after(self) -> usize {
        part(self.says) + part(self.time)
    }

    /// The cells of a whole label: a space for the mark of the chosen one, the sign, the parts and
    /// the sign of the last one.
    pub(super) fn all(self) -> usize {
        3 + self.name + self.after() + 2
    }
}

/// The cells of a part with the gap before it. None for a part that no label has.
fn part(cells: usize) -> usize {
    if cells > 0 { GAP + cells } else { 0 }
}

/// Between two parts of a label.
const GAP: usize = 2;

impl Label {
    pub(super) fn of(sheet: &Sheet<'_>, item: Item) -> Self {
        match item {
            Item::Node(at) => Self::node(sheet, at),
            Item::Fold(at) => Self::fold(sheet, &sheet.folded.folds[at]),
        }
    }

    pub(super) fn node(sheet: &Sheet<'_>, at: usize) -> Self {
        let graph = sheet.graph;
        let node = &graph.nodes[at];
        let (sign, word, role) = node.state.look();
        // Its sign says that it passed or runs, and its time how it goes.
        let told = node.ms.is_some() || node.state == State::Passed || !node.says.is_empty();
        // A script has few words, so its state stands where its time will.
        let is_script = node.column == Column::Scripts;
        let mut says = vec![match told || is_script {
            true => node.says.clone(),
            false => word.to_owned(),
        }];
        if !node.blocked.is_empty() {
            says.push(format!("blocks {}", node.blocked.len()));
        }
        let stopped = |at: &&usize| graph.nodes[**at].state == State::Stopped;
        let stopped = node.after.iter().filter(stopped).count();
        for (count, word) in [
            (node.after.len() - stopped, "not started"),
            (stopped, "stopped"),
        ] {
            if count > 0 {
                says.push(format!("{} {word} after it", fmt::number(count as u64)));
            }
        }
        if let Some((build, test)) = node.phases.filter(|_| sheet.phases) {
            says.push(format!(
                "build {}, tests {}",
                fmt::took(build),
                fmt::took(test)
            ));
        }
        says.extend(besides(graph, node));
        says.retain(|part| !part.is_empty());
        Self {
            sign,
            role,
            name: node.name.clone(),
            says: says.join(", "),
            time: match !told && is_script {
                true => word.to_owned(),
                false => time(node, graph.goes_on),
            },
            last: graph.last.is_some_and(|last| last.node == at),
            quiet: matches!(
                node.state,
                State::Reused | State::NotNeeded | State::Waiting | State::Unknown
            ),
        }
    }

    /// `77 more`, how many of them did what, and the longest of their times.
    fn fold(sheet: &Sheet<'_>, fold: &Fold) -> Self {
        let nodes = || fold.nodes.iter().map(|at| &sheet.graph.nodes[*at]);
        let worst = nodes().map(|node| node.state).min();
        let (sign, _, role) = worst.unwrap_or(State::Unknown).look();
        let most = nodes().filter_map(|node| node.ms).max();
        let one = worst.is_some_and(|state| nodes().all(|node| node.state == state));
        let count = fold.nodes.len() as u64;
        let name = match fold.more {
            true => format!("{} more", fmt::number(count)),
            false => fmt::count(count, "of them", "of them"),
        };
        Self {
            sign,
            role,
            name,
            says: counts(nodes(), one),
            time: match (most, sheet.graph.goes_on) {
                (Some(ms), false) => format!("≤ {}", fmt::took(ms)),
                _ => String::new(),
            },
            last: false,
            quiet: true,
        }
    }

    pub(super) fn spans(&self, t: &Theme, widths: Widths) -> Vec<Span<'static>> {
        let name = padded(&self.name, widths.name);
        let mut spans = vec![Span::raw(" "), t.span(self.role, self.sign), Span::raw(" ")];
        spans.push(match self.quiet {
            true => t.span(Role::Dim, name),
            false => Span::raw(name),
        });
        let role = match self.role {
            Role::Bad | Role::Warn => self.role,
            _ => Role::Dim,
        };
        let says = match self.time.is_empty() {
            true => widths.after(),
            false => part(widths.says),
        };
        if says > 0 {
            let text = padded(&self.says, says - GAP);
            spans.push(t.span(role, format!("{}{text}", " ".repeat(GAP))));
        }
        if !self.time.is_empty() {
            let cells = part(widths.time);
            let role = if self.quiet { Role::Dim } else { Role::Text };
            spans.push(t.span(role, format!("{:>cells$}", self.time)));
        }
        spans.push(match self.last {
            true => Span::styled(format!(" {LAST}"), t.bold()),
            false => Span::raw("  "),
        });
        spans
    }
}

/// The scripts that a target needs and the build before it does not, which no line shows.
fn besides(graph: &Graph, node: &Node) -> Option<String> {
    let build = &graph.nodes[node.build?];
    let names = node.from.iter().filter(|at| !build.from.contains(at));
    let names: Vec<&str> = names.map(|at| graph.nodes[*at].name.as_str()).collect();
    (!names.is_empty()).then(|| format!("also needs {}", names.join(", ")))
}

fn padded(text: &str, cells: usize) -> String {
    let text = fmt::fit(text, cells);
    let pad = cells.saturating_sub(fmt::cells(&text));
    format!("{text}{}", " ".repeat(pad))
}

/// `12s`, and while it goes on `12s of ~40s`, in whole seconds, because parts of one only flicker.
fn time(node: &Node, goes_on: bool) -> String {
    let whole = |ms: u64| if ms < 1000 { ms } else { ms / 1000 * 1000 };
    let working = matches!(node.state, State::Running | State::Building);
    match (node.ms, node.usual_ms) {
        (Some(ms), Some(usual)) if goes_on && working => {
            format!("{} of ~{}", fmt::took(whole(ms)), fmt::took(whole(usual)))
        }
        (Some(ms), None) if goes_on && working => fmt::took(whole(ms)),
        (Some(ms), _) => fmt::took(ms),
        (None, Some(usual)) if matches!(node.state, State::Ready | State::Waiting) => {
            format!("~{}", fmt::took(whole(usual)))
        }
        (None, _) => String::new(),
    }
}

/// `3 running, 40 passed`, or only the word where all of them are the same.
pub(super) fn counts<'a>(nodes: impl Iterator<Item = &'a Node>, one: bool) -> String {
    let mut states: Vec<State> = nodes.map(|node| node.state).collect();
    states.sort_unstable();
    let kinds = states.chunk_by(|a, b| a == b);
    let said = kinds.map(|of| match one {
        true => of[0].look().1.to_owned(),
        false => format!("{} {}", fmt::number(of.len() as u64), of[0].look().1),
    });
    said.collect::<Vec<_>>().join(", ")
}
