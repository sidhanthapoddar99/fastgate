//! What a list of projects says of each: its sums over the last 7 days, and who started its runs.

use super::sums::Sums;
use super::{say, tiles};
use crate::cx::Cx;
use crate::fmt;
use crate::model::look::{Days, Measure};
use crate::pages::Tile;
use crate::theme::Role;
use fastgate_status::Activity;
use ratatui::text::{Line, Span};
use std::cmp::Reverse;
use std::collections::BTreeMap;

/// Every project, alone and as one.
pub(in crate::pages) struct Every {
    pub(in crate::pages) all: One,
    pub(in crate::pages) by: BTreeMap<String, One>,
    before: Option<Sums>,
    oldest: Option<u32>,
    kept: bool,
}

/// One project, or all of them.
#[derive(Clone, Default)]
pub(in crate::pages) struct One {
    sums: Sums,
    starters: BTreeMap<String, u64>,
}

impl Every {
    /// One pass over the days.
    pub(in crate::pages) fn of(cx: &Cx<'_>, a: &Activity) -> Self {
        let days = Days::Week.count();
        let oldest = a.oldest_ms.and_then(|ms| cx.facts.time.age(ms));
        let (mut all, mut before) = (One::default(), Sums::default());
        let mut by: BTreeMap<String, One> = BTreeMap::new();
        for bucket in a.days.iter().filter(|b| b.hour.is_none()) {
            match bucket.age {
                age if age < days => {
                    all.add(bucket);
                    by.entry(bucket.project.clone()).or_default().add(bucket);
                }
                age if age < 2 * days => before.add(bucket),
                _ => {}
            }
        }
        Self {
            all,
            by,
            before: oldest.is_some_and(|o| o >= 2 * days - 1).then_some(before),
            oldest,
            kept: a.oldest_ms.is_some(),
        }
    }

    pub(in crate::pages) fn tiles(&self, cx: &Cx<'_>) -> Vec<Tile> {
        let numbers = tiles::Numbers {
            days: Days::Week,
            now: &self.all.sums,
            before: self.before.as_ref(),
            oldest: self.oldest,
            kept: self.kept,
        };
        tiles::tiles(cx, &numbers)
    }
}

impl One {
    fn add(&mut self, bucket: &fastgate_status::Bucket) {
        self.sums.add(bucket);
        *self.starters.entry(bucket.starter.clone()).or_default() += bucket.runs;
    }

    pub(in crate::pages) fn runs(&self) -> u64 {
        self.sums.runs
    }

    pub(in crate::pages) fn time_ms(&self) -> u64 {
        self.sums.whole_ms
    }

    /// `None`: no run said how many it ran.
    pub(in crate::pages) fn tests(&self) -> Option<u64> {
        self.sums.value(Measure::Tests)
    }

    /// What reuse saved, and whether some of it is not known.
    pub(in crate::pages) fn saved(&self) -> (u64, bool) {
        (self.sums.saved_ms, self.sums.saved_unknown > 0)
    }

    /// Who started its runs, the one with the most first, each with how many and their share.
    pub(in crate::pages) fn starters(&self, cx: &Cx<'_>) -> Vec<Line<'static>> {
        let t = cx.theme;
        let mut all: Vec<(&String, u64)> = self.starters.iter().map(|(by, n)| (by, *n)).collect();
        all.retain(|(_, runs)| *runs > 0);
        all.sort_by_key(|(by, runs)| (Reverse(*runs), *by));
        let names = all.iter().map(|(by, _)| fmt::cells(&say::name(by)));
        let longest = names.max().unwrap_or(0);
        let line = |(by, runs): (&String, u64)| {
            let mut line = say::who(t, by);
            let gap = longest - fmt::cells(&say::name(by));
            let runs_said = fmt::number(runs);
            line.push_span(Span::raw(format!("{:gap$}  {runs_said:>6}", "")));
            let share = say::share(runs, self.sums.runs);
            line.push_span(t.span(Role::Dim, format!("  {share:>4}")));
            line
        };
        all.into_iter().map(line).collect()
    }
}
