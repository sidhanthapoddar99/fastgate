//! The time line of an opened run: what came before the targets, each target on one scale, and
//! what came after them.

mod axis;
pub(crate) mod lane;
mod rows;

use super::chosen::started;
use super::words;
use crate::app::opened::{OpenTarget, Opened};
use crate::cx::Cx;
use crate::fmt::{self, UNKNOWN};
use crate::model::runs::{Silent, outcome, run_usual, run_waited, silent};
use crate::pages::Side;
use crate::theme::{Phase, Role};
use crate::widgets::{bar, filled};
use axis::axis;
use fastgate_status::{CommandRun, TargetCost};
use ratatui::text::{Line, Span};
use rows::{Columns, Row, TOOK, rows};

/// The time line in at most `most` rows, its head included. At least three rows are needed.
pub(super) fn lines(
    cx: &Cx<'_>,
    opened: &Opened,
    run: &CommandRun,
    width: u16,
    most: usize,
) -> Vec<Line<'static>> {
    let targets = opened.targets();
    let columns = Columns::of(width, &targets);
    let rows = rows(run, &targets, opened.target, most.saturating_sub(1));
    let line = Timeline {
        cx,
        run,
        targets: &targets,
        selected: opened.shown(),
        columns,
    };
    let mut lines = vec![line.head()];
    lines.extend(rows.iter().map(|row| line.row(row)));
    lines
}

/// The target whose row stands at `line` of the time line in at most `most` rows, its head
/// included. The rows come from the chosen target, so the mouse over another never moves them.
pub(super) fn target_at(
    opened: &Opened,
    run: &CommandRun,
    most: usize,
    line: usize,
) -> Option<usize> {
    let targets = opened.targets();
    let rows = rows(run, &targets, opened.target, most.saturating_sub(1));
    match rows.get(line.checked_sub(1)?)? {
        Row::Target(at) => Some(*at),
        _ => None,
    }
}

struct Timeline<'a> {
    cx: &'a Cx<'a>,
    run: &'a CommandRun,
    targets: &'a [OpenTarget<'a>],
    selected: usize,
    columns: Columns,
}

/// The texts of one row beside its name and its bar.
#[derive(Default)]
struct Cells {
    bar: Vec<Span<'static>>,
    took: String,
    written: String,
    result: Line<'static>,
}

impl Timeline<'_> {
    fn head(&self) -> Line<'static> {
        // The wait in line is no part of the usual time, so that begins when the wait ends.
        let waited = run_waited(self.run);
        let usual = run_usual(self.run, self.cx.runs()).and_then(|usual| Some(waited? + usual));
        let text = axis(self.run.whole_ms, usual, self.columns.bar);
        let dim = |text: &str| self.cx.theme.span(Role::Dim, text.to_owned());
        let mut line = self.line(
            Span::raw("  "),
            dim(""),
            Cells {
                bar: vec![dim(&text)],
                took: "Took".into(),
                written: "Written".into(),
                result: Line::from(dim("Result")),
            },
        );
        for span in &mut line.spans {
            span.style = self.cx.theme.style(Role::Dim);
        }
        line
    }

    fn line(&self, mark: Span<'static>, name: Span<'static>, cells: Cells) -> Line<'static> {
        let c = &self.columns;
        let mut line = Line::from(vec![mark]);
        let mut add = |cell: Line<'static>, width: u16, side: Side, last: bool| {
            line.spans.extend(filled(cell, width, side).spans);
            if !last {
                line.push_span(Span::raw("  "));
            }
        };
        add(Line::from(name), c.name, Side::Left, false);
        add(Line::from(cells.bar), c.bar, Side::Left, false);
        add(Line::raw(cells.took), TOOK, Side::Right, false);
        if let Some(width) = c.written {
            add(Line::raw(cells.written), width, Side::Right, false);
        }
        add(cells.result, c.result, Side::Left, true);
        line
    }

    fn row(&self, row: &Row) -> Line<'static> {
        let t = self.cx.theme;
        let dim = |text: &str| t.span(Role::Dim, text.to_owned());
        let none = Span::raw("  ");
        match row {
            Row::Target(at) => self.target(*at),
            Row::Others(others) => self.line(
                none,
                dim(&format!("and {} more", others.len())),
                self.others(others),
            ),
            Row::Early => self.part(none, "waited, ready", &[Phase::Waited, Phase::Ready]),
            Row::Waited => self.part(none, "waited", &[Phase::Waited]),
            Row::Ready => self.part(none, "got ready", &[Phase::Ready]),
            Row::Finished => self.part(none, "finished up", &[Phase::Finished]),
            Row::Untold => self.untold(none),
            Row::Unknown => {
                let why = self.run.parts.why().unwrap_or_default();
                Line::from(vec![none, dim(&format!("{UNKNOWN}: {why}"))])
            }
            Row::Reused => {
                let saved = match words::saved(self.run) {
                    Some((ms, true)) => format!(" saved {}+", fmt::took(ms)),
                    Some((ms, false)) => format!(" saved {}", fmt::took(ms)),
                    None => " saving unknown".into(),
                };
                let cells = Cells {
                    bar: vec![dim(&words::reused_names(self.run))],
                    took: "—".into(),
                    result: Line::from(vec![t.span(Role::Ok, "✓"), Span::raw(saved)]),
                    ..Cells::default()
                };
                self.line(none, dim("reused"), cells)
            }
        }
    }

    /// The time that a stopped run worked, when it did not tell on what.
    fn untold(&self, mark: Span<'static>) -> Line<'static> {
        let (sign, word, role) = outcome(fastgate_status::outcome::INTERRUPTED);
        let took = match silent(self.run) {
            Some(Silent::After(ms)) => ms,
            _ => self.run.whole_ms,
        };
        let cells = Cells {
            bar: lane::until_stopped(self.cx.theme, took, self.run.whole_ms, self.columns.bar),
            took: fmt::took(took),
            written: UNKNOWN.into(),
            result: Line::from(self.cx.theme.span(role, format!("{sign} {word}"))),
        };
        self.line(mark, Span::raw("ran"), cells)
    }

    /// The parts of the run that belong to no target. They are drawn where they mostly are: the
    /// wait and the start first, the end last. Only their lengths are measured.
    fn part(&self, mark: Span<'static>, name: &str, phases: &[Phase]) -> Line<'static> {
        let t = self.cx.theme;
        let parts = self.run.parts.read().copied().unwrap_or_default();
        let took = |phase: Phase| match phase {
            Phase::Waited => parts.waited_ms,
            Phase::Ready => parts.ready_ms,
            Phase::Finished => parts.finished_ms,
            _ => 0,
        };
        let whole = self.run.whole_ms;
        let start = match phases {
            [Phase::Ready] => parts.waited_ms,
            [Phase::Finished] => whole.saturating_sub(parts.finished_ms),
            _ => 0,
        };
        let sizes: Vec<(Phase, u64)> = phases.iter().map(|p| (*p, took(*p))).collect();
        let held = phases.contains(&Phase::Waited) && parts.waited_ms > 0;
        let held = held
            .then(|| words::held_by(self.run))
            .flatten()
            .map(|by| match phases {
                [_] => by.to_owned(),
                // The time beside it is that of both parts.
                _ => format!("{} {by}", fmt::took(parts.waited_ms)),
            });
        let cells = Cells {
            bar: bar::lane(t, start, &sizes, whole, self.columns.bar),
            took: fmt::took(sizes.iter().map(|(_, ms)| ms).sum()),
            result: Line::from(t.span(Role::Dim, held.unwrap_or_default())),
            ..Cells::default()
        };
        self.line(mark, t.span(Role::Dim, name.to_owned()), cells)
    }

    fn target(&self, at: usize) -> Line<'static> {
        let t = self.cx.theme;
        let target = &self.targets[at];
        let open = at == self.selected;
        let mark = if open {
            t.span(Role::Accent, "▌ ")
        } else {
            Span::raw("  ")
        };
        let name = match open {
            true => Span::styled(target.name.to_owned(), t.bold()),
            false => Span::raw(target.name.to_owned()),
        };
        let Some(cost) = target.cost else {
            // It failed before it started, so it has neither a time nor a bar.
            let met = self.run.failures.iter().find(|f| f.target == target.name);
            let (sign, word, role) = outcome(met.map_or("", |f| &f.status));
            let cells = Cells {
                took: "—".into(),
                written: "—".into(),
                result: Line::from(t.span(role, format!("{sign} {word}"))),
                ..Cells::default()
            };
            return self.line(mark, name, cells);
        };
        let cells = Cells {
            bar: lane::of(t, cost, self.run.whole_ms, self.columns.bar),
            took: match started(cost) {
                true => fmt::took(cost.wall_ms),
                false => "—".into(),
            },
            written: match cost.writes.read() {
                Some(wrote) => fmt::disk(wrote.bytes),
                None if started(cost) => UNKNOWN.into(),
                None => "—".into(),
            },
            result: self.result(cost),
        };
        self.line(mark, name, cells)
    }

    /// `✗ 3 of 1,212`, `✓ 183 passed`, or the state alone when no test was counted.
    fn result(&self, cost: &TargetCost) -> Line<'static> {
        let (sign, word, role) = outcome(&cost.status);
        let sign = self.cx.theme.span(role, format!("{sign} "));
        let all = |c: &fastgate_status::CaseCounts| {
            [c.passed, c.failed, c.skipped, c.not_run]
                .map(u64::from)
                .iter()
                .sum::<u64>()
        };
        let text = match &cost.cases {
            Some(c) if c.failed > 0 => {
                format!(
                    "{} of {}",
                    fmt::number(c.failed.into()),
                    fmt::number(all(c))
                )
            }
            Some(c) if cost.status == fastgate_status::outcome::PASSED => {
                format!("{} passed", fmt::number(c.passed.into()))
            }
            _ => word.to_owned(),
        };
        Line::from(vec![sign, Span::styled(text, self.cx.theme.style(role))])
    }

    /// What the folded targets did, so that none of them hides a failure.
    fn others(&self, others: &[usize]) -> Cells {
        let t = self.cx.theme;
        let costs: Vec<_> = others.iter().map(|at| self.targets[*at].cost).collect();
        let passed = |c: &&Option<&TargetCost>| {
            c.is_some_and(|c| c.status == fastgate_status::outcome::PASSED)
        };
        let bad = costs.len() - costs.iter().filter(passed).count();
        let names: Vec<&str> = others.iter().map(|at| self.targets[*at].name).collect();
        Cells {
            bar: vec![t.span(Role::Dim, names.join(", "))],
            result: Line::from(match bad {
                0 => t.span(Role::Ok, "✓ all passed"),
                n => t.span(Role::Bad, format!("✗ {n} did not pass")),
            }),
            ..Cells::default()
        }
    }
}
