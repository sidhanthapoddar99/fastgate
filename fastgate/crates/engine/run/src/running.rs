//! Which tests of a target run now, and since when. A runner says it where fastgate starts each
//! test itself, or where its tool tells of each start. It only feeds what a run shows of itself and
//! what fastgate suggests: no result, no order and no limit comes from it.

use crate::case::CaseId;
use crate::contract::CasePriority;
use fastgate_base::progress::{Late, ran_until_stop};
use fastgate_base::sync::lock;
use fastgate_base::time::millis;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use times::Times;

mod times;

pub use times::{Setup, SetupPart, TestTimes};

/// How long a test runs before anyone hears of it. Nearly every test ends sooner, so a run of many
/// fast ones sends nothing.
const LONG: Duration = Duration::from_secs(1);
/// How often the tests are looked at.
const EVERY: Duration = Duration::from_secs(1);
/// The most tests that are told of at once: the ones that have run longest.
const MOST: usize = 64;

/// The tests of one target that started and have not ended.
#[derive(Debug, Default)]
pub struct Running {
    tests: Mutex<HashMap<CaseId, Span>>,
    times: Mutex<Times>,
}

#[derive(Debug, Clone, Copy)]
struct Span {
    since: Instant,
    /// When the process that ran it ended, if that was before the test did.
    cut: Option<Instant>,
}

/// Until this is dropped the test runs.
pub struct During<'r> {
    running: &'r Running,
    id: &'r CaseId,
}

impl Drop for During<'_> {
    fn drop(&mut self) {
        self.running.ended(self.id);
    }
}

impl Running {
    /// The test starts now, also when it ran before.
    pub fn began(&self, id: CaseId) {
        let span = Span {
            since: Instant::now(),
            cut: None,
        };
        let mut tests = lock(&self.tests);
        lock(&self.times).began(&id);
        tests.insert(id, span);
    }

    pub fn ended(&self, id: &CaseId) {
        let mut tests = lock(&self.tests);
        if tests.remove(id).is_some() {
            lock(&self.times).ended(id, &tests);
        }
    }

    /// A test, or a file of them, took so long, and its setup that much more. `setup` is `None`
    /// where the tool does not say it.
    pub(crate) fn tested(&self, tests: Duration, setup: Option<Duration>) {
        lock(&self.times).tested(tests, setup);
    }

    /// One part of the setup took so long, all its `times` together.
    pub(crate) fn part(&self, name: String, took: Duration, times: u32) {
        lock(&self.times).part(name, took, times);
    }

    /// Where the time of the tests went.
    pub(crate) fn times(&self) -> TestTimes {
        lock(&self.times).told()
    }

    /// The test runs from now until the answer is dropped.
    pub fn during<'r>(&'r self, id: &'r CaseId) -> During<'r> {
        self.began(id.clone());
        During { running: self, id }
    }

    /// The process that ran the test ended first, so it runs no more and has no end.
    pub fn cut(&self, id: &CaseId) {
        if let Some(span) = lock(&self.tests).get_mut(id) {
            span.cut.get_or_insert_with(Instant::now);
        }
    }

    /// The tests that run now, by name.
    pub fn names(&self) -> Vec<String> {
        let now = self.of(|_, span| span.cut.is_none().then_some(span.since));
        let mut names: Vec<String> = now.into_iter().map(|(id, _)| id.0).collect();
        names.sort();
        names
    }

    /// The tests whose process ended first.
    #[cfg(test)]
    pub(crate) fn cut_off(&self) -> Vec<String> {
        let cut = self.of(|_, span| span.cut).into_iter();
        cut.map(|(id, _)| id.0).collect()
    }

    /// Those that have run for [`LONG`], the longest first.
    fn long(&self, now: Instant) -> Vec<(CaseId, Instant)> {
        self.of(|_, span| {
            let ran = now.saturating_duration_since(span.since);
            (span.cut.is_none() && ran >= LONG).then_some(span.since)
        })
    }

    /// Those that `counts` gives a start, the earliest first.
    fn of(&self, counts: impl Fn(&CaseId, &Span) -> Option<Instant>) -> Vec<(CaseId, Instant)> {
        let mut some: Vec<(CaseId, Instant)> = lock(&self.tests)
            .iter()
            .filter_map(|(id, span)| Some((id.clone(), counts(id, span)?)))
            .collect();
        some.sort_by(|a, b| (a.1, &a.0).cmp(&(b.1, &b.0)));
        some.truncate(MOST);
        some
    }
}

/// A test that has run for a while, with its secrets masked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Long {
    pub test: String,
    pub ran: Duration,
    /// The time that 19 of 20 of its passes stayed within. `None` with no history.
    pub usual: Option<Duration>,
    /// What it may take at most.
    pub cap: Duration,
}

impl Long {
    /// What a stopped target says of its tests that had not ended.
    pub(crate) fn ran_until_stop(tests: &[Self]) -> Vec<String> {
        let longest = tests.iter().map(|test| test.ran).max().unwrap_or_default();
        let late = |test: &Self| Late {
            test: Some(test.test.clone()),
            started_ms: millis(longest.saturating_sub(test.ran)),
            usual_ms: test.usual.map(millis),
            cap_ms: Some(millis(test.cap)),
            not_back: None,
        };
        let late: Vec<_> = tests.iter().map(|test| (None, late(test))).collect();
        ran_until_stop(&late, millis(longest))
    }
}

/// The tests of a target, or of one part of it, that have run for a while, the longest first. They
/// stand for all that were told before, so none left is an empty list.
pub struct Told<'a> {
    pub target: &'a str,
    pub part: Option<&'a str>,
    pub tests: &'a [Long],
}

/// Hears of the tests that have run for a while.
pub type Hears<'a> = dyn Fn(Told<'_>) + Sync + 'a;

/// What the looks at one target's tests need.
pub(crate) struct Looks<'a> {
    pub running: &'a Running,
    pub target: &'a str,
    pub part: Option<&'a str>,
    /// What each test usually takes, and its limit.
    pub history: &'a [CasePriority],
    pub cap: Duration,
    /// Masks a secret in a test's name.
    pub shown: &'a (dyn Fn(&str) -> String + Sync),
    pub hears: &'a Hears<'a>,
    pub last: Mutex<Last>,
}

/// The last look at a target's tests, and what was told then.
#[derive(Default)]
pub(crate) struct Last {
    at: Option<Instant>,
    told: Vec<Known>,
}

/// A test with the start it had when it was told of, and what was looked up for it.
#[derive(Clone, PartialEq)]
struct Known {
    id: CaseId,
    since: Instant,
    usual: Option<Duration>,
}

impl Looks<'_> {
    /// Tells of the tests that have run for a while, once a second at most and only when they are
    /// others than before.
    pub(crate) fn look(&self, now: Instant) {
        let mut last = lock(&self.last);
        let due = |at: Instant| now.saturating_duration_since(at) >= EVERY;
        if !last.at.is_none_or(due) {
            return;
        }
        last.at = Some(now);
        let long = self.running.long(now);
        let told = |(id, since): &(CaseId, Instant)| {
            let told = last.told.iter();
            let mut told = told.filter(|told| told.since == *since && told.id == *id);
            told.next().cloned()
        };
        let long: Vec<Known> = long
            .into_iter()
            .map(|test| told(&test).unwrap_or_else(|| self.known(test)))
            .collect();
        if long != last.told {
            self.tell(&long, now);
            last.told = long;
        }
    }

    /// The target ended, so none of its tests runs any more. Gives those that had not ended when
    /// their process was stopped, without the ones that are `judged`: their own result says it.
    pub(crate) fn end(&self, judged: impl Fn(&CaseId) -> bool) -> Vec<Long> {
        let now = Instant::now();
        let mut last = lock(&self.last);
        if !last.told.is_empty() {
            last.told.clear();
            self.tell(&[], now);
        }
        // As if each had ended now, so its time is the time it had.
        let cut = self.running.of(|id, span| {
            let ran = span
                .cut
                .unwrap_or(now)
                .saturating_duration_since(span.since);
            (!judged(id)).then(|| now.checked_sub(ran).unwrap_or(now))
        });
        let cut = cut.into_iter();
        cut.map(|test| self.long(&self.known(test), now)).collect()
    }

    fn tell(&self, tests: &[Known], now: Instant) {
        let tests: Vec<Long> = tests.iter().map(|test| self.long(test, now)).collect();
        (self.hears)(Told {
            target: self.target,
            part: self.part,
            tests: &tests,
        });
    }

    fn known(&self, (id, since): (CaseId, Instant)) -> Known {
        let past = self.history.iter().find(|past| past.case == id);
        Known {
            usual: past.and_then(|past| past.p95),
            id,
            since,
        }
    }

    fn long(&self, test: &Known, now: Instant) -> Long {
        Long {
            test: (self.shown)(&test.id.0),
            ran: now.saturating_duration_since(test.since),
            usual: test.usual,
            cap: self.cap,
        }
    }
}

#[cfg(test)]
mod tests;
