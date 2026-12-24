//! The time line of a run that ended: the run itself with its parts, and each target under it on
//! the same scale.

mod axis;
pub(crate) mod lane;
mod rows;

use super::timebox::Drawn;
use super::words;
use crate::app::opened::OpenTarget;
use crate::cx::Cx;
use crate::fmt::{self, UNKNOWN};
use crate::model::runs::{cases_of, outcome, run_usual, run_waited, silent};
use crate::model::spent::started;
use crate::pages::Side;
use crate::pages::ran;
use crate::pages::said::Tip;
use crate::say::fitting;
use crate::theme::{Phase, Role};
use crate::widgets::{bar, filled};
use axis::axis;
use fastgate_status::{CommandParts, CommandRun, ReusedPass, SharedBuild, TargetCost};
use ratatui::text::{Line, Span};
use rows::{Columns, GAP, SIGN, TOOK, build_name, build_result, shared_builds};
pub(super) use rows::{Row, rows};
use std::ops::Range;

/// The scale, and a line for each of these rows.
pub(super) fn lines(
    cx: &Cx<'_>,
    drawn: &Drawn<'_>,
    (width, rows): (u16, &[Row]),
) -> Vec<Line<'static>> {
    let line = Timeline {
        cx,
        run: drawn.run,
        columns: Columns::of(width, drawn),
        targets: &drawn.targets,
        drawn,
        width,
    };
    let mut lines = vec![line.head()];
    lines.extend(rows.iter().map(|row| line.row(row)));
    lines
}

/// What the mouse reads in the row of the whole run: over its bar the part, beside it all of it.
pub(super) fn parts(cx: &Cx<'_>, drawn: &Drawn<'_>, width: u16) -> Vec<(Range<u16>, Tip)> {
    let columns = Columns::of(width, drawn);
    let run = drawn.run;
    let from = GAP + columns.name + GAP;
    let whole = super::table::tip(cx, drawn, crate::app::opened::Spot::Whole);
    let mut said = Vec::new();
    let mut to = 0;
    if let Some(parts) = run.parts.read().filter(|_| silent(run).is_none()) {
        for (phase, at) in bar::places(parts, run.whole_ms, columns.bar) {
            let at = from + at.start..from + at.end;
            if to < at.start {
                said.push((to..at.start, whole.clone()));
            }
            to = at.end;
            said.push((at, ran::part(run, phase, parts)));
        }
    }
    said.push((to..width.max(to), whole));
    said
}

/// The result of a target that an earlier pass answered for.
const REUSED: &str = "✓ reused";

/// `✗ failed`.
fn ended(status: &str) -> (Role, String) {
    let (sign, word, role) = outcome(status);
    (role, format!("{sign} {word}"))
}

/// `✗ 3 of 1,212`, `✓ 183 passed`, or the state alone when no test was counted.
fn result(cost: &TargetCost) -> (Role, String) {
    let (sign, word, role) = outcome(&cost.status);
    let text = match &cost.cases {
        Some(c) if c.failed > 0 => {
            let (failed, all) = (fmt::number(c.failed.into()), fmt::number(cases_of(c)));
            format!("{sign} {failed} of {all}")
        }
        Some(c) if cost.status == fastgate_status::outcome::PASSED => {
            format!("{sign} {} passed", fmt::number(c.passed.into()))
        }
        _ => format!("{sign} {word}"),
    };
    (role, text)
}

struct Timeline<'a> {
    cx: &'a Cx<'a>,
    run: &'a CommandRun,
    targets: &'a [OpenTarget<'a>],
    drawn: &'a Drawn<'a>,
    columns: Columns,
    width: u16,
}

/// The texts of one row beside its name and its bar.
#[derive(Default)]
struct Cells {
    bar: Vec<Span<'static>>,
    took: String,
    result: Line<'static>,
}

impl Timeline<'_> {
    fn head(&self) -> Line<'static> {
        // The wait in line is no part of the usual time, so that begins when the wait ends.
        let waited = run_waited(self.run);
        let usual = run_usual(self.run, self.cx).and_then(|usual| Some(waited? + usual));
        let text = axis(self.run.whole_ms, usual, self.columns.bar);
        let dim = |text: &str| self.cx.theme.span(Role::Dim, text.to_owned());
        let mut line = self.line(
            Span::raw("  "),
            dim(&self.count()),
            Cells {
                bar: vec![dim(&text)],
                took: "Took".into(),
                result: Line::from(dim(match self.columns.result {
                    SIGN => "",
                    _ => "Result",
                })),
            },
        );
        for span in &mut line.spans {
            span.style = self.cx.theme.style(Role::Dim);
        }
        line
    }

    /// How many targets ran, so that a box with few rows does not hide that there are more.
    fn count(&self) -> String {
        match self.targets.len() {
            0 => String::new(),
            n => fmt::count(n as u64, "target", "targets"),
        }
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
        let mut result = cells.result;
        if c.result == SIGN {
            result = result.spans.first().map_or_else(Line::default, |span| {
                let sign: String = span.content.chars().take(1).collect();
                Line::from(Span::styled(sign, span.style))
            });
        }
        add(result, c.result, Side::Left, true);
        line
    }

    fn row(&self, row: &Row) -> Line<'static> {
        let t = self.cx.theme;
        let dim = |text: &str| t.span(Role::Dim, text.to_owned());
        let marked = self.drawn.shown.is_some_and(|shown| row.tells_of(shown));
        let mark = match marked {
            true => t.span(Role::Accent, "▌ "),
            false => Span::raw("  "),
        };
        match row {
            Row::Whole => self.whole(mark),
            Row::Parts => self.parts(mark),
            Row::Unknown => {
                let why = self.run.parts.why().unwrap_or_default();
                let room = self.width.saturating_sub(GAP);
                let text = fmt::fit(&format!("{UNKNOWN}: {why}"), room.into());
                Line::from(vec![mark, dim(&text)])
            }
            Row::Build(at) => self.build(mark, &shared_builds(self.run)[*at]),
            Row::Target(at) => self.target(mark, *at, marked),
            Row::Others(others) => self.line(
                mark,
                dim(&format!("and {} more", others.len())),
                self.others(others),
            ),
            Row::Reused => self.reused(mark),
            Row::ReusedOne(at) => self.reused_one(mark, &self.run.reused[*at]),
        }
    }

    /// The run itself. Of one that was stopped before it told what it did, only what came before
    /// its work is known.
    fn whole(&self, mark: Span<'static>) -> Line<'static> {
        let (t, run, cells) = (self.cx.theme, self.run, self.columns.bar);
        let bar = match run.parts.read() {
            parts if silent(run).is_some() => lane::untold(t, parts, cells),
            Some(parts) => bar::placed(t, &bar::places(parts, run.whole_ms, cells)),
            None => bar::bar(t, None, cells),
        };
        let (role, text) = ended(&run.result);
        let cells = Cells {
            bar,
            took: fmt::took(run.whole_ms),
            result: Line::from(t.span(role, text)),
        };
        self.line(mark, Span::raw("whole run"), cells)
    }

    /// Each part of the run with its sign and its length, in fewer words where they do not fit.
    fn parts(&self, mark: Span<'static>) -> Line<'static> {
        let parts = self.run.parts.read().copied().unwrap_or_default();
        let parts = match silent(self.run) {
            // What is kept as its end is the work that it did not tell of.
            Some(_) => CommandParts {
                finished_ms: 0,
                ..parts
            },
            None => parts,
        };
        let said = |short: bool| {
            let mut line = Line::from(mark.clone());
            for phase in Phase::ALL.into_iter().filter(|p| p.of(&parts) > 0) {
                if line.spans.len() > 1 {
                    line.push_span(Span::raw(if short { "  " } else { "   " }));
                }
                let word = if short { phase.word() } else { phase.words() };
                let t = self.cx.theme;
                line.push_span(Span::styled(t.fill(phase), t.phase(phase)));
                line.push_span(t.span(Role::Dim, format!(" {word} ")));
                line.push_span(Span::raw(fmt::took(phase.of(&parts))));
            }
            line
        };
        let long = said(false);
        match long.width() <= self.width.into() {
            true => long,
            false => said(true),
        }
    }

    /// A build that served more than one target. It is in the time of the one that made it too.
    fn build(&self, mark: Span<'static>, build: &SharedBuild) -> Line<'static> {
        let t = self.cx.theme;
        let parts = [(Phase::Built, build.wall_ms)];
        let whole = self.run.whole_ms;
        let (role, text) = build_result(build);
        let cells = Cells {
            bar: bar::lane(t, build.start_ms, &parts, whole, self.columns.bar),
            took: fmt::took(build.wall_ms),
            result: Line::from(t.span(role, text)),
        };
        self.line(mark, t.span(Role::Dim, build_name(build)), cells)
    }

    /// Every target that did not run, in one row.
    fn reused(&self, mark: Span<'static>) -> Line<'static> {
        let t = self.cx.theme;
        let saved = match words::saved(self.run) {
            Some((ms, true)) => format!(" saved {}+", fmt::took(ms)),
            Some((ms, false)) => format!(" saved {}", fmt::took(ms)),
            None => " saving unknown".into(),
        };
        let cells = Cells {
            bar: vec![t.span(Role::Dim, words::reused_names(self.run))],
            took: "—".into(),
            result: Line::from(vec![t.span(Role::Ok, "✓"), Span::raw(saved)]),
        };
        self.line(mark, t.span(Role::Dim, "reused"), cells)
    }

    fn reused_one(&self, mark: Span<'static>, pass: &ReusedPass) -> Line<'static> {
        let t = self.cx.theme;
        let saved = match pass.saved_ms {
            Some(ms) => {
                let saved = format!("saved {}", fmt::took(ms));
                let room = usize::from(self.columns.bar);
                fitting(&[format!("reused, {saved}"), saved], room)
            }
            None => "reused".to_owned(),
        };
        let cells = Cells {
            bar: vec![t.span(Role::Dim, saved)],
            took: "—".into(),
            result: Line::from(t.span(Role::Ok, REUSED)),
        };
        self.line(mark, t.span(Role::Dim, pass.target.clone()), cells)
    }

    fn target(&self, mark: Span<'static>, at: usize, marked: bool) -> Line<'static> {
        let t = self.cx.theme;
        let target = &self.targets[at];
        let name = match marked {
            true => Span::styled(target.name.to_owned(), t.bold()),
            false => Span::raw(target.name.to_owned()),
        };
        let Some(cost) = target.cost else {
            // It failed before it started, so it has neither a time nor a bar.
            let met = self.run.failures.iter().find(|f| f.target == target.name);
            let (role, text) = ended(met.map_or("", |f| &f.status));
            let cells = Cells {
                took: "—".into(),
                result: Line::from(t.span(role, text)),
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
            result: {
                let (role, text) = result(cost);
                Line::from(t.span(role, text))
            },
        };
        self.line(mark, name, cells)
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
