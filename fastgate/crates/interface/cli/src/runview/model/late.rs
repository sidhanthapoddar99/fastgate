//! What of a run goes on longer than usual, and what still ran when it was told to stop.

use super::{Model, Target};
use crate::frame::events::seen::LongTest;
use fastgate_base::progress::{Late, far_over, ran_until_stop};
use fastgate_base::time::millis;
use std::time::{Duration, Instant};

/// A test that has run for a while, in a target or in one part of it.
#[derive(Debug, Clone)]
pub(super) struct Long {
    part: Option<String>,
    test: String,
    started: Instant,
    usual: Option<Duration>,
    cap: Duration,
}

impl Long {
    /// The test's ID in its target.
    fn id(&self) -> String {
        match &self.part {
            Some(part) => format!("{part}::{}", self.test),
            None => self.test.clone(),
        }
    }
}

/// `at` on the clock that read `now_ms` at `now`.
fn on_clock(at: Instant, (now, now_ms): (Instant, u64)) -> u64 {
    now_ms.saturating_sub(millis(now.saturating_duration_since(at)))
}

impl Target {
    /// Its tests that have run for a while, the longest first. The moments are on the clock that
    /// read `now_ms` at `now`.
    fn tests_now(&self, (now, now_ms): (Instant, u64)) -> Vec<Late> {
        let late = |test: &Long| Late {
            test: Some(test.id()),
            started_ms: on_clock(test.started, (now, now_ms)),
            usual_ms: test.usual.map(millis),
            cap_ms: Some(millis(test.cap)),
            not_back: None,
        };
        let mut late: Vec<Late> = self.long.iter().map(late).collect();
        late.sort_by(|a, b| (a.started_ms, &a.test).cmp(&(b.started_ms, &b.test)));
        late
    }

    /// The target as a whole, while it goes on.
    fn whole_now(&self, clock: (Instant, u64)) -> Option<Late> {
        let started = self.started.filter(|_| !self.state.ended())?;
        Some(Late {
            test: None,
            started_ms: on_clock(started, clock),
            usual_ms: self.plan.median.map(millis),
            cap_ms: None,
            not_back: self.not_back(),
        })
    }

    /// How many of its tests have not ended, by the number that its last such run had. A target
    /// that is one test, such as a command, says nothing by it.
    fn not_back(&self) -> Option<u64> {
        let tests = self.plan.cases.filter(|tests| *tests > 1)?;
        u64::try_from(tests.saturating_sub(self.done)).ok()
    }
}

impl Model {
    /// The tests of the target, or of one `part` of it, that have run for a while: all of them, in
    /// place of those told before.
    pub(crate) fn tests(
        &mut self,
        (name, part): (&str, Option<&str>),
        tests: Vec<LongTest>,
        now: Instant,
    ) {
        /// More than what two messages about one start can differ by.
        const APART: Duration = Duration::from_secs(1);
        let Some(target) = self.target(name) else {
            return;
        };
        let of_part = |long: &Long| long.part.as_deref() == part;
        let (before, others) = std::mem::take(&mut target.long)
            .into_iter()
            .partition::<Vec<_>, _>(of_part);
        target.long = others;
        target.long.extend(tests.into_iter().map(|test| {
            let ran = Duration::from_millis(test.ran_ms);
            let started = now.checked_sub(ran).unwrap_or(now);
            // One start keeps the moment it was first told with, so no view sees it move.
            let told = before
                .iter()
                .find(|told| told.test == test.test && started < told.started + APART);
            Long {
                part: part.map(str::to_owned),
                started: told.map_or(started, |told| told.started),
                usual: test.usual_ms.map(Duration::from_millis),
                cap: Duration::from_millis(test.cap_ms),
                test: test.test,
            }
        }));
    }

    /// What of `t` has gone on far longer than it usually does, the longest first: its tests, or
    /// the target as a whole when it is late and no test that is known to run explains it. The
    /// moments are on the clock that read `now_ms` at `now`.
    pub(super) fn target_late(t: &Target, (now, now_ms): (Instant, u64)) -> Vec<Late> {
        let spent = |late: &Late| Duration::from_millis(now_ms.saturating_sub(late.started_ms));
        let far = |late: &Late| {
            let [usual, cap] = [late.usual_ms, late.cap_ms].map(|ms| ms.map(Duration::from_millis));
            far_over(spent(late), usual, cap)
        };
        let mut late = t.tests_now((now, now_ms));
        late.retain(far);
        // A command that waits for room says so itself.
        if late.is_empty() && t.waits.is_empty() && t.builds == 0 {
            let mut whole = t.whole_now((now, now_ms));
            if let (Some(whole), Some(ready)) = (&mut whole, t.ready) {
                whole.started_ms = on_clock(ready, (now, now_ms));
            }
            late.extend(whole.filter(far));
        }
        late
    }

    /// What of each target is late, with the moments counted from the run's start.
    pub(crate) fn late(&self, now: Instant) -> Vec<(String, Vec<Late>)> {
        let clock = self.clock(now);
        let late = |t: &Target| (t.label(), Self::target_late(t, clock));
        let late = self.targets.iter().map(late);
        late.filter(|(_, late)| !late.is_empty()).collect()
    }

    /// What a run that is stopped now says of what had not ended: the tests that have run for a
    /// while, and the target itself where none is known.
    pub(crate) fn still_running(&self, now: Instant) -> Vec<String> {
        let clock = self.clock(now);
        let labels: Vec<String> = self.targets.iter().map(Target::label).collect();
        let mut running = Vec::new();
        for (t, label) in self.targets.iter().zip(&labels) {
            let tests = t.tests_now(clock);
            let whole = t.whole_now(clock).filter(|_| tests.is_empty());
            let late = tests.into_iter().chain(whole);
            running.extend(late.map(|late| (Some(label.as_str()), late)));
        }
        running.sort_by_key(|(_, late)| late.started_ms);
        ran_until_stop(&running, clock.1)
    }
}
