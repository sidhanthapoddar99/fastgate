//! Why a run did not pass, or how far one got that was stopped, as a part of its details: a row
//! with a name for each thing that the run recorded. What it did not record has no row, and no
//! number is worked out from the others.

mod counts;

use crate::fmt;
use crate::model::runs::{Silent, outcome as told_as, silent};
use crate::model::spent;
use crate::pages::opened::{HOW_FAR, fault, words};
use crate::pages::said::{Said, Tip};
use crate::pages::which::path_lines;
use crate::say;
use crate::theme::{Role, Theme};
use crate::widgets::details::{flowed, heading};
use crate::widgets::{APART, cut, ends, under, wrapped};
use fastgate_status::{CommandFailure, CommandRun, outcome};
use ratatui::text::{Line, Span};

/// The part of one run, its values broken for one width. A run that passed has none.
pub(super) struct Broke {
    title: &'static str,
    rows: Vec<Row>,
    /// The names of what stays in a box with few rows, the first the longest. Those of a pair
    /// share one row where not each has its own.
    keeps: &'static [[&'static str; 2]],
    /// So many rows it has before another part of the details gets one.
    least: usize,
}

/// A name, and what the run recorded for it.
struct Row {
    name: &'static str,
    value: Vec<Line<'static>>,
    /// The path that the value is, whose end says more than its start.
    path: Option<String>,
    tip: Option<Tip>,
}

impl Row {
    fn new(name: &'static str, value: Vec<Line<'static>>) -> Self {
        Self {
            name,
            value,
            path: None,
            tip: None,
        }
    }

    /// The value in at most `most` lines. The last one says when there is more.
    fn within(mut self, t: &Theme, most: usize, width: u16) -> Self {
        if self.value.len() <= most {
            return self;
        }
        if let Some(path) = self.path.take().filter(|_| most == 1) {
            self.value = vec![end_of(t, &path, usize::from(width))];
            return self;
        }
        self.value.truncate(most);
        if let Some(mut last) = self.value.pop() {
            if last.width() < usize::from(width) {
                last.push_span(Span::raw("…"));
            } else {
                last = cut(last, width.saturating_sub(1));
            }
            self.value.push(last);
        }
        self
    }

    /// This row with the value of the next one behind its own, for a box without a row for each.
    fn with(mut self, t: &Theme, next: Self, width: u16) -> Self {
        let mut line = in_one(self.value);
        let cells = usize::from(width);
        self.value = match (next.name, next.path) {
            ("Place", Some(path)) => {
                // The reason has what it needs, but the file's name and the line stay too.
                let file = path.rsplit(['/', '\\']).next().map_or(0, fmt::cells);
                let least = (file + 1).min(cells * 2 / 3);
                let left = cells.saturating_sub(line.width() + APART).max(least);
                vec![ends(line, end_of(t, &path, left), width)]
            }
            ("Place", None) => vec![line],
            (name, _) => {
                line.push_span(Span::raw(if name == "Stopped" { " " } else { ", " }));
                line.extend(in_one(next.value).spans);
                vec![line]
            }
        };
        self
    }
}

fn end_of(t: &Theme, path: &str, cells: usize) -> Line<'static> {
    Line::from(Span::styled(say::tail(path, cells), t.bold()))
}

/// The lines of a value that was broken for a width, as one again.
fn in_one(value: Vec<Line<'static>>) -> Line<'static> {
    let mut one = Line::default();
    for line in value {
        if !one.spans.is_empty() {
            one.push_span(Span::raw(" "));
        }
        one.extend(line.spans);
    }
    one
}

/// Whether a run has this part, which names its result: one that did not pass.
pub(crate) fn is_told(run: &CommandRun) -> bool {
    fault::broke(run).is_some() || run.result == outcome::INTERRUPTED
}

/// Makes the rows of a run in the look and the width of their values.
struct Maker<'a> {
    t: &'a Theme,
    run: &'a CommandRun,
    width: u16,
}

impl Broke {
    /// `names`: the cells of the column of the names.
    pub(super) fn of(t: &Theme, run: &CommandRun, (width, names): (u16, u16)) -> Option<Self> {
        if !is_told(run) {
            return None;
        }
        let width = width.saturating_sub(names).max(1);
        let make = Maker { t, run, width };
        if fault::broke(run).is_none() {
            return Some(Self {
                title: HOW_FAR,
                rows: make.stopped(),
                keeps: &[["Result", "Stopped"]],
                least: 1,
            });
        }
        Some(Self {
            title: match run.result == outcome::NOT_RUN {
                true => "Why it could not run",
                false => "Why it failed",
            },
            rows: make.failed(),
            keeps: &[["Result", "Failed"], ["Reason", "Place"]],
            least: 4,
        })
    }

    /// Every row under its heading, for a box that scrolls.
    pub(super) fn told(self, t: &Theme, (width, names): (u16, u16)) -> Said {
        let mut said = Said::default();
        said.add([heading(t, self.title, width)]);
        for row in self.rows {
            let lines = under(t, (row.name, names), row.value);
            match row.tip {
                Some(tip) => lines.into_iter().for_each(|l| said.told(l, tip.clone())),
                None => said.add(lines),
            }
        }
        said
    }

    /// The rows that this part has before another one gets any.
    pub(super) fn least(&self) -> usize {
        self.least.min(self.kept().len())
    }

    /// Where the rows stand that stay, the first the longest.
    fn kept(&self) -> Vec<usize> {
        let at = |name| self.rows.iter().position(|row| row.name == name);
        self.keeps
            .iter()
            .flatten()
            .filter_map(|name| at(*name))
            .collect()
    }

    /// Takes two of the rows that stay as one, the first ones first, until `most` lines are
    /// enough for them.
    fn join(&mut self, t: &Theme, most: usize, width: u16) {
        for [first, next] in self.keeps {
            if self.kept().len() <= most {
                return;
            }
            let at = |name| self.rows.iter().position(|row| row.name == name);
            let (Some(to), Some(from)) = (at(*first), at(*next)) else {
                continue;
            };
            let next = self.rows.remove(from);
            let row = std::mem::replace(&mut self.rows[to], Row::new(first, Vec::new()));
            self.rows[to] = row.with(t, next, width);
        }
    }

    /// As much as `most` lines hold: first a line for each of the rows that stay, then the
    /// heading, then the whole of those rows, and then the others as far as they fit whole.
    pub(super) fn short(
        mut self,
        t: &Theme,
        (width, names): (u16, u16),
        most: usize,
    ) -> Vec<Line<'static>> {
        let inner = width.saturating_sub(names).max(1);
        self.join(t, most, inner);
        let mut left = most;
        let mut gets = vec![0; self.rows.len()];
        let kept = self.kept();
        for at in kept.iter().take(most) {
            gets[*at] = 1;
            left -= 1;
        }
        let headed = left > 0;
        left -= usize::from(headed);
        for at in kept {
            let more = self.rows[at].value.len().saturating_sub(1).min(left);
            gets[at] += more;
            left -= more;
        }
        for (row, gets) in self.rows.iter().zip(&mut gets) {
            if *gets == 0 && row.value.len() <= left {
                *gets = row.value.len();
                left -= *gets;
            }
        }
        let head = headed.then(|| heading(t, self.title, width));
        let rows = self
            .rows
            .into_iter()
            .zip(gets)
            .filter(|(_, gets)| *gets > 0);
        let lines = rows.flat_map(|(row, gets)| {
            let row = row.within(t, gets, inner);
            under(t, (row.name, names), row.value)
        });
        head.into_iter().chain(lines).collect()
    }
}

impl Maker<'_> {
    fn text(&self, name: &'static str, text: &str) -> Row {
        Row::new(name, wrapped(self.t, Role::Text, text, self.width))
    }

    /// How it ended, with the sign and the word of every list.
    fn result(&self) -> Row {
        let (sign, word, role) = told_as(&self.run.result);
        // In a list it is one of many. Here it is what the part is about.
        let role = if role == Role::Dim { Role::Warn } else { role };
        let said = self.t.span(role, format!("{sign} {word}"));
        Row::new("Result", vec![Line::from(said)])
    }

    fn failed(&self) -> Vec<Row> {
        let first = fault::first_failure(self.run);
        let mut rows = vec![self.result()];
        if self.run.result == outcome::INTERRUPTED {
            rows.push(self.stop());
        }
        rows.extend(self.counts());
        if let Some(first) = first {
            rows.extend(self.which(first));
        }
        let why = first.map_or_else(|| words::no_cause(self.run).to_owned(), say::cause::of);
        rows.push(self.text("Reason", &why));
        rows.extend(first.and_then(|first| self.place(first)));
        rows
    }

    /// What failed first: the target, its step or its test, and the other targets that failed.
    fn which(&self, first: &CommandFailure) -> Vec<Row> {
        let script = fault::script(self.run, first);
        let mut rows = match &script {
            Some(script) => vec![
                self.text("Script", &script.name),
                self.text("Not run", &say::list(&script.targets)),
            ],
            None => vec![self.text("Target", &first.target)],
        };
        let blocked = script.map_or_else(Vec::new, |script| script.targets);
        match first.case_id.as_deref() {
            Some(test) => {
                let mut value = vec![Span::raw(test.to_owned())];
                let failed = fault::tests_failed(self.run).0;
                if failed > 1 {
                    let of = format!("first of {}", fmt::number(failed));
                    value.extend([Span::raw("  "), self.t.span(Role::Dim, of)]);
                }
                rows.push(Row::new("Test", flowed(value, self.width)));
            }
            None => rows.extend(fault::step(self.run, first).map(|step| self.text("Step", step))),
        }
        let mut others: Vec<&str> = Vec::new();
        for failure in &self.run.failures {
            let name = failure.target.as_str();
            let told = name == first.target || blocked.iter().any(|target| target == name);
            if !told && !others.contains(&name) {
                others.push(name);
            }
        }
        if !others.is_empty() {
            rows.push(self.text("Also failed", &say::list(&others)));
        }
        rows
    }

    /// Where in the code. What never ran has no line that failed.
    fn place(&self, first: &CommandFailure) -> Option<Row> {
        let Some(at) = first.location.as_deref().map(say::cause::place) else {
            let none = "No file or line was kept.";
            let none = wrapped(self.t, Role::Dim, none, self.width);
            return (first.status != outcome::NOT_RUN).then(|| Row::new("Place", none));
        };
        let bold = |text: String| Line::from(Span::styled(text, self.t.bold()));
        let cells = usize::from(self.width);
        let lines = path_lines(at, cells).into_iter().map(bold).collect();
        Some(Row {
            path: Some(at.to_owned()),
            ..Row::new("Place", lines)
        })
    }

    /// When it was stopped, and during which targets.
    fn stop(&self) -> Row {
        let cut = self.run.targets.iter();
        let cut = cut.filter(|t| t.status == outcome::INTERRUPTED);
        let cut: Vec<&str> = cut.map(|t| t.target.as_str()).collect();
        let during = match cut.is_empty() {
            true => String::new(),
            false => format!(", during {}", say::list(&cut)),
        };
        let after = fmt::took(self.run.whole_ms);
        self.text("Stopped", &format!("after {after}{during}"))
    }

    /// Nothing failed in it, so all there is to say is what it did until then.
    fn stopped(&self) -> Vec<Row> {
        let run = self.run;
        let silent = silent(run);
        let mut rows = vec![self.result(), self.stop()];
        rows.extend(match silent {
            Some(Silent::After(ms)) => Some(self.text("Worked", &fmt::took(ms))),
            Some(Silent::BeforeWork) => Some(self.text("Worked", "not yet: no target had started")),
            Some(Silent::Unknown) | None => None,
        });
        rows.extend(self.done());
        // What did not run is the rest of what is done, so it stands beside that.
        let counts = self.counts().into_iter();
        let (late, counts): (Vec<Row>, Vec<Row>) = counts.partition(|row| row.name == "Not run");
        rows.extend(late.into_iter().chain(counts));
        let missing = silent.and_then(|silent| words::missing(run, silent));
        rows.extend(missing.map(|what| self.text("Not recorded", what)));
        rows
    }

    /// The targets that ended before the stop. `None` when none was recorded.
    fn done(&self) -> Option<Row> {
        let all = &self.run.targets;
        let ended = |status: &str| !matches!(status, outcome::INTERRUPTED | outcome::NOT_RUN);
        let ended = all.iter().filter(|t| spent::started(t) && ended(&t.status));
        let ended: Vec<&str> = ended.map(|t| t.target.as_str()).collect();
        let names = match ended.is_empty() {
            true => String::new(),
            false => format!(": {}", say::list(&ended)),
        };
        let of = fmt::count(all.len() as u64, "target", "targets");
        let said = format!("{} of {of}{names}", ended.len());
        (!all.is_empty()).then(|| self.text("Done", &said))
    }
}
