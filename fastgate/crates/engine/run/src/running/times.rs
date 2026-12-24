//! Where the time of a target's tests went, as far as its runner says so: which test the target
//! waited for at its end, and what the setup took. Suggestions come from it, and nothing else.

use super::Span;
use crate::case::CaseId;
use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

/// What a target says of its tests' time once it has ended.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TestTimes {
    /// The test that ended last, and how long it ran after every other one had ended: zero where
    /// they run one after another. `None` where the runner says no starts, and for fewer than two.
    pub last: Option<(CaseId, Duration)>,
    /// `None` where the runner does not tell setup from tests.
    pub setup: Option<Setup>,
}

impl TestTimes {
    /// With every name as a person may see it.
    pub(crate) fn shown(mut self, shown: &dyn Fn(&str) -> String) -> Self {
        if let Some((id, _)) = &mut self.last {
            id.0 = shown(&id.0);
        }
        if let Some(most) = self.setup.as_mut().and_then(|setup| setup.most.as_mut()) {
            most.name = shown(&most.name);
        }
        self
    }
}

/// Every time is added up over all tests, also over those that ran side by side.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Setup {
    /// What ran before and after the tests themselves, the loading of a web test file with it.
    pub setup: Duration,
    pub tests: Duration,
    /// What the most of it was, where the tool names it.
    pub most: Option<SetupPart>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SetupPart {
    /// In words that follow "most of it is", such as "the fixture `database`".
    pub name: String,
    pub took: Duration,
    /// How often it was set up.
    pub times: u32,
}

/// What is known of it while the target runs.
#[derive(Debug, Default)]
pub(super) struct Times {
    ended: usize,
    /// The one test that runs, and since when no other does.
    alone: Option<(CaseId, Instant)>,
    last: Option<(CaseId, Duration)>,
    tests: Duration,
    setup: Option<Duration>,
    parts: BTreeMap<String, (Duration, u32)>,
}

impl Times {
    pub(super) fn began(&mut self, id: &CaseId) {
        self.alone.take_if(|(alone, _)| alone != id);
    }

    /// `left`: the tests that have not ended.
    pub(super) fn ended(&mut self, id: &CaseId, left: &HashMap<CaseId, Span>) {
        self.ended += 1;
        let mut live = left.iter().filter(|(_, span)| span.cut.is_none());
        match (live.next(), live.next()) {
            (None, _) => {
                let alone = self.alone.take().filter(|(alone, _)| alone == id);
                let ran = alone.map_or(Duration::ZERO, |(_, since)| since.elapsed());
                self.last = Some((id.clone(), ran));
            }
            (Some((one, _)), None) if self.alone.is_none() => {
                self.alone = Some((one.clone(), Instant::now()));
            }
            _ => {}
        }
    }

    pub(super) fn tested(&mut self, tests: Duration, setup: Option<Duration>) {
        self.tests += tests;
        if let Some(setup) = setup {
            *self.setup.get_or_insert_default() += setup;
        }
    }

    pub(super) fn part(&mut self, name: String, took: Duration, times: u32) {
        let part = self.parts.entry(name).or_default();
        part.0 += took;
        part.1 = part.1.saturating_add(times);
    }

    pub(super) fn told(&self) -> TestTimes {
        let most = self.parts.iter().max_by_key(|(_, (took, _))| *took);
        let most = most.map(|(name, (took, times))| SetupPart {
            name: name.clone(),
            took: *took,
            times: *times,
        });
        TestTimes {
            last: self.last.clone().filter(|_| self.ended > 1),
            setup: self.setup.map(|setup| Setup {
                setup,
                tests: self.tests,
                most,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::case::CaseId;
    use crate::running::Running;
    use std::time::Duration;

    fn id(name: &str) -> CaseId {
        CaseId(name.into())
    }

    /// The last test, and whether it ran on after all others.
    fn last(running: &Running) -> Option<(String, bool)> {
        let last = running.times().last;
        last.map(|(id, alone)| (id.0, alone >= Duration::from_millis(20)))
    }

    #[test]
    fn the_test_that_all_others_leave_running_has_the_time_that_it_ran_alone() {
        let running = Running::default();
        let wait = || std::thread::sleep(Duration::from_millis(30));
        for name in ["long", "short", "other"] {
            running.began(id(name));
        }
        // What nobody saw start says nothing, and a test whose process died runs no more.
        running.ended(&id("unseen"));
        assert_eq!(last(&running), None);
        running.ended(&id("short"));
        running.cut(&id("other"));
        running.ended(&id("other"));
        wait();
        running.ended(&id("long"));
        assert_eq!(last(&running), Some(("long".into(), true)));
        // One after another, no test waits for a single one of them.
        running.began(id("next"));
        wait();
        running.ended(&id("next"));
        assert_eq!(last(&running), Some(("next".into(), false)));
    }

    #[test]
    fn a_test_that_got_company_again_was_not_alone_at_the_end() {
        let running = Running::default();
        running.began(id("long"));
        running.began(id("one"));
        running.ended(&id("one"));
        std::thread::sleep(Duration::from_millis(30));
        running.began(id("two"));
        running.ended(&id("two"));
        running.ended(&id("long"));
        assert_eq!(last(&running), Some(("long".into(), false)));
    }

    #[test]
    fn one_test_alone_is_no_last_one_and_a_tool_may_say_nothing_of_the_setup() {
        let running = Running::default();
        running.began(id("only"));
        running.ended(&id("only"));
        running.tested(Duration::from_secs(1), None);
        assert_eq!(running.times(), Default::default());
    }
}
