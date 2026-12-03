//! Try kernel reclaim once per cgroup and admission budget. Ordinary charge fluctuations
//! between polls do not reopen the same attempt.

use crate::machine::cgroup::reclaim;
use crate::schedule::Reason;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq)]
struct Budget {
    limit: u64,
    committed: u64,
}

struct Attempt {
    budget: Budget,
    failure: Option<String>,
}

#[derive(Default)]
pub(super) struct Attempts(BTreeMap<PathBuf, Attempt>);

#[derive(Debug, PartialEq, Eq)]
enum Outcome<'a> {
    Replan,
    Wait(Option<&'a str>),
}

impl Attempts {
    pub(super) fn describe(&mut self, reason: &Reason, may_reclaim: bool) -> (String, bool) {
        let mut why = crate::view::reason_text(reason);
        let Reason::Cgroup {
            dir,
            need,
            limit,
            reserved,
            committed,
            ..
        } = reason
        else {
            return (why, false);
        };
        let reading = match reclaim::sample(dir) {
            Ok(sample) => sample,
            Err(error) => return (format!("{why}. memory.stat unavailable: {error}"), false),
        };
        let mut report = reading.report();
        let budget = Budget {
            limit: *limit,
            committed: *committed,
        };
        let outcome = self.try_once(dir, budget, || {
            if !may_reclaim {
                return None;
            }
            let short = reading.shortfall(budget.limit, need.checked_add(*reserved)?)?;
            let result = reading.reclaim(short);
            if result.is_err()
                && let Ok(after) = reclaim::sample(dir)
            {
                report = after.report();
            }
            Some(result)
        });
        why.push_str(&format!(". {report}"));
        if let Outcome::Wait(Some(error)) = outcome {
            why.push_str(&format!(". memory.reclaim: {error}"));
        }
        (why, outcome == Outcome::Replan)
    }

    fn try_once(
        &mut self,
        dir: &Path,
        budget: Budget,
        run: impl FnOnce() -> Option<io::Result<()>>,
    ) -> Outcome<'_> {
        if self.0.get(dir).is_some_and(|last| last.budget == budget) {
            return Outcome::Wait(self.0[dir].failure.as_deref());
        }
        let Some(result) = run() else {
            return Outcome::Wait(None);
        };
        let failure = result.err().map(|error| error.to_string());
        let replan = failure.is_none();
        self.0.insert(dir.to_owned(), Attempt { budget, failure });
        if replan {
            Outcome::Replan
        } else {
            Outcome::Wait(self.0[dir].failure.as_deref())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: u64 = 160;
    const INITIAL: Budget = Budget {
        limit: LIMIT,
        committed: 0,
    };

    #[test]
    fn successful_reclaim_replans_once_for_each_budget_and_cgroup() {
        let mut tries = Attempts::default();
        let first = Path::new("first");
        let second = Path::new("second");
        assert_eq!(
            tries.try_once(first, INITIAL, || Some(Ok(()))),
            Outcome::Replan
        );
        assert_eq!(
            tries.try_once(first, INITIAL, || panic!("repeat reclaim")),
            Outcome::Wait(None)
        );
        assert_eq!(
            tries.try_once(second, INITIAL, || Some(Ok(()))),
            Outcome::Replan
        );
        let changed = Budget {
            committed: 16,
            ..INITIAL
        };
        assert_eq!(
            tries.try_once(first, changed, || Some(Ok(()))),
            Outcome::Replan
        );
    }

    #[test]
    fn only_a_write_consumes_the_attempt_and_a_partial_write_keeps_waiting() {
        let mut tries = Attempts::default();
        let group = Path::new("group");
        assert_eq!(tries.try_once(group, INITIAL, || None), Outcome::Wait(None));
        let error = io::Error::from(rustix::io::Errno::AGAIN);
        let message = error.to_string();
        let waiting = Outcome::Wait(Some(&message));
        assert_eq!(tries.try_once(group, INITIAL, || Some(Err(error))), waiting);
        assert_eq!(
            tries.try_once(group, INITIAL, || panic!("repeat reclaim")),
            waiting
        );
    }
}
