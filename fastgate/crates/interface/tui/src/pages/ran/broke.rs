//! Why a run did not pass, as the last part of its details: how it ended in its colour at the end
//! of the heading, the whole reason, and the place in the code on a line of its own.

use crate::fmt;
use crate::model::runs::{Silent, silent};
use crate::pages::opened::{HOW_FAR, fault, words};
use crate::pages::which::path_lines;
use crate::say;
use crate::theme::{Role, Theme};
use crate::widgets::details::{heading, ruled};
use crate::widgets::{APART, ends, wrapped};
use fastgate_status::{CommandRun, outcome};
use ratatui::text::{Line, Span};

/// What stands in the part. A run that passed has none.
pub(super) struct Broke {
    title: &'static str,
    role: Role,
    sign: &'static str,
    /// How it ended: `3 of 1,395 tests failed`.
    ended: String,
    why: String,
    place: Option<Place>,
}

enum Place {
    At(String),
    NotKept,
}

impl Broke {
    pub(super) fn of(run: &CommandRun) -> Option<Self> {
        let first = fault::first_failure(run);
        let Some(ended) = fault::broke(run) else {
            return (run.result == outcome::INTERRUPTED).then(|| Self::stopped(run));
        };
        let (title, role, sign) = match run.result == outcome::NOT_RUN {
            true => ("Why it could not run", Role::Warn, "!"),
            false => ("Why it failed", Role::Bad, "✗"),
        };
        let place = first.and_then(|first| match first.location.as_deref() {
            Some(at) => Some(Place::At(say::cause::place(at).to_owned())),
            // What never ran has no line of code that failed.
            None if first.status == outcome::NOT_RUN => None,
            None => Some(Place::NotKept),
        });
        let why = first.map_or_else(|| words::no_cause(run).to_owned(), say::cause::of);
        Some(Self {
            title,
            role,
            sign,
            ended,
            why,
            place,
        })
    }

    /// Nothing failed in it, so all there is to say is how long it ran and what that left out.
    fn stopped(run: &CommandRun) -> Self {
        let silent = silent(run);
        let said = words::stopped(run, silent.unwrap_or(Silent::Unknown));
        let why = match silent.and_then(|silent| words::missing(run, silent)) {
            Some(what) => format!("{said}, so {what}."),
            None => format!("{said}."),
        };
        Self {
            title: HOW_FAR,
            role: Role::Warn,
            sign: "–",
            ended: format!("stopped after {}", fmt::took(run.whole_ms)),
            why,
            place: None,
        }
    }

    /// The whole part where it fits in `rows`, else as much of it as tells most.
    pub(super) fn lines(&self, t: &Theme, width: u16, rows: usize) -> Vec<Line<'static>> {
        let mut head = self.head(t, width);
        let mut why = wrapped(t, Role::Text, &self.why, width);
        let mut place = self.place(t, width);
        if head.len() + why.len() + place.len() > rows {
            return self.short(t, head, (width, rows));
        }
        head.append(&mut why);
        head.append(&mut place);
        head
    }

    /// In too few rows the place takes one line and the reason is cut. With no row left for the
    /// reason both share a line, and where they do not fit there the heading goes, so its sign
    /// stands before the reason.
    fn short(
        &self,
        t: &Theme,
        mut head: Vec<Line<'static>>,
        (width, rows): (u16, usize),
    ) -> Vec<Line<'static>> {
        let place = match &self.place {
            Some(Place::At(at)) => Some(say::tail(at, usize::from(width))),
            _ => None,
        };
        let place = place.map(|at| Line::from(Span::styled(at, t.bold())));
        let mut why = wrapped(t, Role::Text, &self.why, width);
        if head.len() + usize::from(place.is_some()) >= rows {
            let taken = place.as_ref().map_or(0, |place| place.width() + APART);
            let one = why.len() == 1 && why[0].width() + taken <= usize::from(width);
            if one && head.len() < rows {
                head.push(ends(why.remove(0), place.unwrap_or_default(), width));
                return head;
            }
            head.clear();
            why = wrapped(t, self.role, &format!("{} {}", self.sign, self.why), width);
        }
        let left = rows.saturating_sub(head.len() + usize::from(place.is_some()));
        let cut = why.len() > left;
        why.truncate(left);
        if let Some(last) = why.last_mut().filter(|_| cut) {
            last.push_span(Span::raw("…"));
        }
        head.extend(why.into_iter().chain(place));
        head.truncate(rows);
        head
    }

    /// The heading with how it ended, which stands under it where they do not fit on one line.
    fn head(&self, t: &Theme, width: u16) -> Vec<Line<'static>> {
        /// The rule before and after the title, and a space before what stands at its end.
        const RULE: usize = 6;
        let ended = format!("{} {}", self.sign, self.ended);
        let both = fmt::cells(self.title) + RULE + fmt::cells(&ended);
        if both <= usize::from(width) {
            let ended = vec![t.span(self.role, ended)];
            return vec![ruled(t, self.title, ended, width)];
        }
        let mut lines = vec![heading(t, self.title, width)];
        lines.extend(wrapped(t, self.role, &ended, width));
        lines
    }

    fn place(&self, t: &Theme, width: u16) -> Vec<Line<'static>> {
        match &self.place {
            Some(Place::At(at)) => path_lines(at, usize::from(width))
                .into_iter()
                .map(|line| Line::from(Span::styled(line, t.bold())))
                .collect(),
            Some(Place::NotKept) => wrapped(t, Role::Dim, "No file or line was kept.", width),
            None => Vec::new(),
        }
    }
}
