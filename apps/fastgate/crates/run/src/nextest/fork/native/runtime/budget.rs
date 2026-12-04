//! Reserve optional work separately from the plain deadline on each actual scheduler slot.

use fastgate_process::process::capture::CaseDeadline;
use std::{
    process::Command,
    sync::Mutex,
    time::{Duration, Instant},
};

const STARTUP: Duration = Duration::from_millis(150);
const FINISH: Duration = Duration::from_millis(100);
const ATTEMPT: Duration = Duration::from_millis(250);

pub(in crate::nextest::fork) struct Budget {
    ordinary: Instant,
    shared: Duration,
    limit: Duration,
    slots: Box<[Mutex<Ledger>]>,
}

#[derive(Default)]
struct Ledger {
    spent: Duration,
    reserved: Duration,
}

impl Budget {
    pub(in crate::nextest::fork) fn new(
        ordinary: Instant,
        limit: Duration,
        shared: Duration,
        slots: usize,
    ) -> Self {
        Self {
            ordinary,
            limit,
            shared: shared.min(limit),
            slots: (0..slots).map(|_| Mutex::default()).collect(),
        }
    }

    pub(in crate::nextest::fork) fn discovery(&self, limit: CaseDeadline) -> Window<'_> {
        self.window(limit, Some(0))
    }

    pub(in crate::nextest::fork) fn case(
        &self,
        limit: CaseDeadline,
        command: &Command,
    ) -> Window<'_> {
        // Nextest assigns and writes the global slot after it acquires it.
        let slot = command
            .get_envs()
            .find_map(|(name, value)| {
                (name == "NEXTEST_TEST_GLOBAL_SLOT").then_some(value?.to_str()?)
            })
            .and_then(|text| text.parse::<usize>().ok());
        self.window(limit, slot)
    }

    fn window(&self, limit: CaseDeadline, slot: Option<usize>) -> Window<'_> {
        let ledger = slot.and_then(|slot| self.slots.get(slot));
        let mut spent = self.shared;
        let hold = ledger.and_then(|ledger| {
            let mut ledger_state = ledger.lock().ok()?;
            spent = self.shared + ledger_state.spent;
            if spent + ledger_state.reserved + ATTEMPT > self.limit {
                return None;
            }
            ledger_state.reserved += ATTEMPT;
            Some(ledger)
        });
        let (setup, reserved) = if hold.is_some() {
            (STARTUP, ATTEMPT)
        } else {
            (Duration::ZERO, Duration::ZERO)
        };
        Window {
            clock: limit.with_optional_window(self.ordinary + spent, setup, reserved),
            hold,
        }
    }

    pub(in crate::nextest::fork) fn elapsed(&self) -> Duration {
        self.shared
            + self
                .slots
                .iter()
                .filter_map(|slot| slot.lock().ok().map(|ledger| ledger.spent))
                .max()
                .unwrap_or_default()
    }
}

pub(in crate::nextest::fork) struct Window<'a> {
    pub(in crate::nextest::fork) clock: CaseDeadline,
    hold: Option<&'a Mutex<Ledger>>,
}

impl Window<'_> {
    pub(in crate::nextest::fork) fn finish_by(
        &self,
        now: Instant,
        actual_deadline: Instant,
        until: Instant,
    ) -> Instant {
        let setup = actual_deadline.saturating_duration_since(self.clock.plain());
        let finish = FINISH.min(ATTEMPT.saturating_sub(setup));
        now.checked_add(finish)
            .map_or(until, |limit| limit.min(until))
    }

    pub(in crate::nextest::fork) fn settle(self, actual_deadline: Instant, finalizing: Duration) {
        let Some(hold) = self.hold else { return };
        let launch = actual_deadline.saturating_duration_since(self.clock.plain());
        let used = (launch + finalizing).min(ATTEMPT);
        if let Ok(mut ledger) = hold.lock() {
            ledger.reserved -= ATTEMPT;
            ledger.spent += used;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_recorders_can_only_spend_the_slots_reserved_optional_window() {
        let ordinary = Instant::now() + Duration::from_secs(4);
        let extra = ATTEMPT * 3;
        let budget = Budget::new(ordinary, extra, Duration::ZERO, 2);
        let deadline = CaseDeadline::new(ordinary + extra, ordinary + extra);
        let mut case = Command::new("unused");
        case.env("NEXTEST_TEST_GLOBAL_SLOT", "0");
        for earlier in 0..3 {
            let window = budget.case(deadline, &case);
            assert!(window.hold.is_some());
            assert_eq!(window.clock.plain(), ordinary + ATTEMPT * earlier);
            let run_ends = window.clock.plain() + STARTUP;
            window.settle(run_ends, FINISH);
        }
        let exhausted = budget.case(deadline, &case);
        assert!(exhausted.hold.is_none());
        assert_eq!(exhausted.clock.plain(), ordinary + extra);
        case.env("NEXTEST_TEST_GLOBAL_SLOT", "1");
        let idle = budget.case(deadline, &case);
        assert_eq!(idle.clock.plain(), ordinary);
        assert!(idle.hold.is_some());
    }

    #[test]
    fn a_concurrent_reservation_cannot_authorize_more_plain_time() {
        let ordinary = Instant::now() + Duration::from_secs(4);
        let budget = Budget::new(ordinary, ATTEMPT, Duration::ZERO, 1);
        let deadline = CaseDeadline::new(ordinary + ATTEMPT, ordinary + ATTEMPT);
        let first = budget.discovery(deadline);
        let second = budget.discovery(deadline);
        assert!(first.hold.is_some());
        assert!(second.hold.is_none());
        assert_eq!(second.clock.plain(), ordinary);
        first.settle(ordinary, Duration::ZERO);
        assert!(budget.discovery(deadline).hold.is_some());
    }
}
