//! What each run that goes on was allowed and used at the looks of the last minutes, for the chart
//! of one run. It keeps what each look at the queue has read and reads nothing itself.

use super::RECENT;
use crate::doc::{Moment, QueueView, Running};
use fastgate_base::time::millis;
use std::collections::BTreeMap;

/// The looks at each run, oldest first.
#[derive(Debug, Default)]
pub(super) struct Past {
    runs: BTreeMap<String, Vec<Moment>>,
}

impl Past {
    /// Keeps this look and gives each run its past: the changes that the run noted itself, until
    /// the first look at it, and the looks from then on. A run that has gone is forgotten.
    pub(super) fn keep(&mut self, queue: &mut QueueView) {
        let at_ms = queue.clock.read_at_ms;
        let oldest = at_ms.saturating_sub(millis(RECENT));
        let mut kept = std::mem::take(&mut self.runs);
        for run in queue.running.iter_mut().filter(|run| !run.claim) {
            let mut looks = kept.remove(&run.run).unwrap_or_default();
            // A document between two looks at the queue has the same look again, and after the
            // clock is set back, the looks before that lie ahead.
            looks.retain(|look| (oldest..at_ms).contains(&look.at_ms));
            looks.push(look(run, at_ms));
            let first = looks.first().map_or(at_ms, |look| look.at_ms);
            run.past.retain(|change| change.at_ms < first);
            run.past.extend(&looks);
            self.runs.insert(run.run.clone(), looks);
        }
    }
}

fn look(run: &Running, at_ms: u64) -> Moment {
    Moment {
        at_ms,
        allowed: run.threads,
        busy: run.cpu_threads,
        memory_allowed: run.memory,
        memory_in_use: run.memory_now,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wait::tests::{holder, view};

    /// What the run `api` was allowed and kept busy at each moment of its past, after a look that
    /// saw it with `now`. It noted two changes itself, at 100 s and 200 s.
    fn seen(past: &mut Past, at_s: u64, now: (u32, f64)) -> Vec<(u64, u32, Option<f64>)> {
        let mut run = holder("api", None, false);
        (run.threads, run.cpu_threads) = (now.0, Some(now.1));
        run.past = [(100, 4), (200, 8)]
            .map(|(at_s, allowed)| Moment {
                at_ms: at_s * 1_000,
                allowed,
                ..Moment::default()
            })
            .into();
        let mut queue = view(vec![run], Vec::new());
        queue.clock.read_at_ms = at_s * 1_000;
        past.keep(&mut queue);
        let past = &queue.running[0].past;
        past.iter()
            .map(|it| (it.at_ms / 1_000, it.allowed, it.busy))
            .collect()
    }

    #[test]
    fn a_run_has_its_own_changes_before_the_first_look_and_the_looks_after_it() {
        let mut past = Past::default();
        let noted = [(100, 4, None), (200, 8, None)];
        let first = (300, 8, Some(6.0));
        assert_eq!(seen(&mut past, 300, (8, 6.0)), [noted[0], noted[1], first]);
        // The same look once more, and then the next one.
        assert_eq!(seen(&mut past, 300, (8, 6.0)), [noted[0], noted[1], first]);
        let next = (301, 12, Some(7.0));
        let all = [noted[0], noted[1], first, next];
        assert_eq!(seen(&mut past, 301, (12, 7.0)), all);
        // The looks of over ten minutes ago go. What the run noted until then stays.
        let late = seen(&mut past, 901, (12, 9.0));
        assert_eq!(late, [noted[0], noted[1], next, (901, 12, Some(9.0))]);
    }

    #[test]
    fn a_run_that_has_gone_is_forgotten() {
        let mut past = Past::default();
        seen(&mut past, 300, (8, 6.0));
        past.keep(&mut view(Vec::new(), Vec::new()));
        assert!(past.runs.is_empty());
    }
}
