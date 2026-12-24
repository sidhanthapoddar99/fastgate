//! Ranges of days, how commands went in them, and sums over what each target cost.

use crate::model::sum::{Ratio, Sum, ratio};
use crate::model::time::Time;
use crate::pages::Page;
use fastgate_status::{CommandDay, CommandParts, Commands, Spread, TargetDay};
use std::collections::BTreeMap;

/// The time range a person looks at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Range {
    Today,
    Week,
    Month,
}

impl Range {
    pub(crate) fn window(self) -> Window {
        match self {
            Self::Today => Window { from: 0, to: 0 },
            Self::Week => Window { from: 0, to: 6 },
            Self::Month => Window { from: 0, to: 29 },
        }
    }

    /// The same number of days before it.
    pub(crate) fn before(self) -> Window {
        match self {
            Self::Today => Window { from: 1, to: 1 },
            Self::Week => Window { from: 7, to: 13 },
            Self::Month => Window { from: 30, to: 59 },
        }
    }

    pub(crate) fn before_name(self) -> &'static str {
        match self {
            Self::Today => "the day before",
            Self::Week => "the week before",
            Self::Month => "the 30 days before",
        }
    }
}

/// Days by how many lie between them and today, both ends included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Window {
    pub(crate) from: u32,
    pub(crate) to: u32,
}

impl Window {
    pub(crate) fn holds(self, age: u32) -> bool {
        (self.from..=self.to).contains(&age)
    }
}

/// What every page is narrowed to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Scope {
    pub(crate) project: Option<String>,
    pub(crate) range: Range,
    /// How Activity is looked at.
    pub(crate) look: super::look::Look,
    /// How Analytics is.
    pub(crate) study: super::study::Study,
    /// What Improve shows beside its list.
    pub(crate) worth: super::worth::Worth,
    /// Which picture of a run is drawn, and which of its folds are open.
    pub(crate) shape: super::shape::Shape,
    /// Runs given `--filter` or `--case` are shown. They are hidden at first, because an agent
    /// makes many and each tells little of how the project goes.
    pub(crate) narrowed: bool,
    /// Projects in temporary folders are shown. They are hidden at first, because trials and tests
    /// make many of them and nobody works in one.
    pub(crate) temporary: bool,
}

impl Scope {
    /// The project that `page` shows, or every project.
    pub(crate) fn project_on(&self, page: Page) -> Option<&String> {
        match (page, &self.study.export) {
            (Page::Analytics, Some(export)) => export.project.as_ref(),
            _ => self.project.as_ref(),
        }
    }

    pub(crate) fn project_on_mut(&mut self, page: Page) -> &mut Option<String> {
        match (page, &mut self.study.export) {
            (Page::Analytics, Some(export)) => &mut export.project,
            _ => &mut self.project,
        }
    }
}

/// How commands went.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Outcomes {
    pub(crate) passed: u64,
    pub(crate) failed: u64,
    pub(crate) not_run: u64,
    pub(crate) interrupted: u64,
}

impl Outcomes {
    /// Without the interrupted ones, which a person ended.
    pub(crate) fn runs(&self) -> u64 {
        self.passed + self.failed + self.not_run
    }
}

pub(super) fn is(project: Option<&str>, of: &str) -> bool {
    project.is_none_or(|p| p == of)
}

fn commands<'a>(
    c: &'a Commands,
    project: Option<&'a str>,
    w: Window,
) -> impl Iterator<Item = &'a CommandDay> {
    c.days
        .iter()
        .filter(move |d| w.holds(d.age) && is(project, &d.project))
}

pub(crate) fn outcomes(c: &Commands, project: Option<&str>, w: Window) -> Outcomes {
    let mut out = Outcomes::default();
    for d in commands(c, project, w) {
        out.passed += u64::from(d.passed);
        out.failed += u64::from(d.failed);
        out.not_run += u64::from(d.not_run);
        out.interrupted += u64::from(d.interrupted);
    }
    out
}

/// The whole times of the commands in the window.
pub(crate) fn wholes(c: &Commands, project: Option<&str>, w: Window) -> Spread {
    let mut out = Spread::default();
    for d in commands(c, project, w) {
        out.add(&d.whole);
    }
    out
}

/// The five parts, and how many commands could not say.
pub(crate) fn parts(c: &Commands, project: Option<&str>, w: Window) -> (CommandParts, u64) {
    let mut sum = CommandParts::default();
    let mut unknown = 0;
    for d in commands(c, project, w) {
        sum.waited_ms += d.parts.waited_ms;
        sum.ready_ms += d.parts.ready_ms;
        sum.built_ms += d.parts.built_ms;
        sum.tested_ms += d.parts.tested_ms;
        sum.finished_ms += d.parts.finished_ms;
        unknown += u64::from(d.parts_unknown);
    }
    (sum, unknown)
}

/// Days of the window, today included, since fastgate began to count. At least 1, so it can
/// divide.
pub(crate) fn covered(c: &Commands, time: &Time, w: Window) -> u32 {
    let oldest = c.oldest_ms.and_then(|ms| time.age(ms)).unwrap_or_else(|| {
        let days = c.days.iter().map(|d| d.age);
        days.chain(c.targets.iter().map(|t| t.age))
            .max()
            .unwrap_or(0)
    });
    (w.to.min(oldest) + 1).saturating_sub(w.from).max(1)
}

/// Whether fastgate counted all of the window. When it began later, or on its first day, runs may
/// be missing, so no run is no proof that none was made.
pub(crate) fn all_counted(c: &Commands, time: &Time, w: Window) -> bool {
    c.oldest_ms
        .is_some_and(|ms| time.age(ms).is_none_or(|age| age > w.to))
}

/// Sums over target days. They count target runs, not commands.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Totals {
    pub(crate) runs: u64,
    pub(crate) failed: u64,
    pub(crate) wall_ms: u64,
    pub(crate) reused: u64,
    pub(crate) written: Sum,
    pub(crate) cpu_ms: Sum,
    /// The wall time of the runs in `cpu_ms`, missing for days that did not keep it.
    pub(crate) cpu_wall_ms: Sum,
    pub(crate) saved_ms: Sum,
    pub(crate) build_ms: Sum,
    /// The wall time of the runs in `build_ms`, missing for days that did not keep it.
    pub(crate) split_wall_ms: Sum,
    pub(crate) test_ms: Sum,
}

/// How the time of target runs went: building, testing and what was neither.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Split {
    pub(crate) built: u64,
    pub(crate) tested: u64,
    pub(crate) other: u64,
    /// No run named a phase, as with a plain command. Its time counts as testing, as it does in
    /// the time of the whole run, and may hold a build that nobody told of.
    pub(crate) untold: bool,
}

impl Split {
    /// Of the runs that said how their time went. `None`: none did, or how long those took was not
    /// kept.
    pub(crate) fn of(t: &Totals) -> Option<Self> {
        let (built, tested) = (t.build_ms.known, t.test_ms.known);
        let wall = t.split_wall_ms.known;
        if wall == 0 || !t.split_wall_ms.exact() {
            return None;
        }
        let untold = built + tested == 0;
        let tested = if untold { wall } else { tested };
        Some(Self {
            built,
            tested,
            other: wall.saturating_sub(built + tested),
            untold,
        })
    }

    pub(crate) fn whole(&self) -> u64 {
        self.built + self.tested + self.other
    }
}

impl Totals {
    pub(crate) fn add(&mut self, day: &TargetDay) {
        self.runs += day.runs;
        self.failed += day.failed;
        self.wall_ms += day.wall_ms;
        self.reused += day.reused;
        self.written
            .add(day.write_bytes, day.write_unknown, day.runs);
        self.cpu_ms.add(day.cpu_ms, day.cpu_unknown, day.runs);
        self.cpu_wall_ms.add_all(day.cpu_wall_ms, day.runs);
        self.saved_ms
            .add(day.saved_ms, day.saved_unknown, day.reused);
        let wall = match day.phases_unknown {
            0 => Some(day.wall_ms),
            _ => day.phases_wall_ms,
        };
        self.split_wall_ms.add_all(wall, day.runs);
        self.build_ms
            .add(day.build_ms, day.phases_unknown, day.runs);
        self.test_ms.add(day.test_ms, day.phases_unknown, day.runs);
    }
}

pub(crate) fn days<'a>(
    c: &'a Commands,
    project: Option<&'a str>,
    w: Window,
) -> impl Iterator<Item = &'a TargetDay> {
    c.targets
        .iter()
        .filter(move |d| w.holds(d.age) && is(project, &d.project))
}

pub(crate) fn total<'a>(days: impl Iterator<Item = &'a TargetDay>) -> Totals {
    let mut sum = Totals::default();
    days.for_each(|d| sum.add(d));
    sum
}

/// One pass, one total per key, in key order.
pub(crate) fn grouped<'a, K: Ord>(
    days: impl Iterator<Item = &'a TargetDay>,
    key: impl Fn(&'a TargetDay) -> K,
) -> BTreeMap<K, Totals> {
    let mut out: BTreeMap<K, Totals> = BTreeMap::new();
    for d in days {
        out.entry(key(d)).or_default().add(d);
    }
    out
}

/// The threads that whole runs kept busy. Targets run side by side, so it divides by the runs'
/// built and tested time, not by the sum of their targets' times.
pub(crate) fn threads_busy(t: &Totals, parts: &CommandParts, parts_unknown: u64) -> Ratio {
    let bottom = Sum {
        known: parts.built_ms + parts.tested_ms,
        missing: parts_unknown,
        of: parts_unknown + 1,
    };
    ratio(&t.cpu_ms, &bottom)
}

/// The threads that one target kept busy while it ran: exact when the wall time of the measured
/// runs was kept, else at least what they share over every run.
pub(crate) fn target_threads(t: &Totals) -> Ratio {
    if t.cpu_wall_ms.exact() && !t.cpu_ms.unknown() && t.cpu_wall_ms.known > 0 {
        return Ratio::Exact(t.cpu_ms.known as f64 / t.cpu_wall_ms.known as f64);
    }
    ratio(&t.cpu_ms, &Sum::exactly(t.wall_ms))
}

#[cfg(test)]
mod tests;
