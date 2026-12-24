//! How long a run has left, and when a waiting one may start. Nothing here knows the screen.

use fastgate_base::progress::time_left;
use fastgate_base::time::millis;
use fastgate_status::{QueueView, Running, Waiting};
use std::cmp::Reverse;
use std::time::Duration;

const SECOND: u64 = 1000;

/// Time since the queue was read. A run goes on between two readings, but never further than the
/// next one should have come, so a reading that is late does not count on by itself.
pub(super) fn gone(q: &QueueView, now_ms: u64) -> u64 {
    let gone = now_ms.saturating_sub(q.clock.read_at_ms);
    gone.min(q.clock.every_ms)
}

/// Against the usual time of a run like it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Left {
    For(u64),
    Over(u64),
    /// It has no usual time, or the process that should end it is gone.
    Unknown,
}

/// What a run of more than one target is called when its fastgate does not say which they are.
const UNTOLD: &str = "several targets";

/// Whether the run has more than one target, so that its label is no name of one.
pub(super) fn is_several(r: &Running) -> bool {
    r.target == UNTOLD || r.targets.as_ref().is_some_and(|all| all.len() > 1)
}

/// Whether nothing says what the targets of the run are, or do.
pub(super) fn is_untold(r: &Running) -> bool {
    r.target == UNTOLD
}

pub(super) fn left(r: &Running, gone: u64) -> Left {
    let Some(usual) = r.usual_ms.filter(|u| *u > 0 && r.holder_alive) else {
        return Left::Unknown;
    };
    let ran = r.running_ms.saturating_add(gone);
    match time_left(Duration::from_millis(usual), Duration::from_millis(ran)) {
        Some(left) => Left::For(millis(left)),
        // Less than a second over is not worth an alarm.
        None if ran - usual < SECOND => Left::For(0),
        None => Left::Over(ran - usual),
    }
}

/// The order of the table: first what is late, the latest on top, then what ends soonest, then
/// what nobody can say. All of them move at one speed, so the rows never change places.
pub(super) fn order(r: &Running) -> (u8, Reverse<u64>, u64) {
    match left(r, 0) {
        Left::Over(ms) => (0, Reverse(ms), 0),
        Left::For(ms) => (1, Reverse(0), ms),
        Left::Unknown => (2, Reverse(0), 0),
    }
}

/// When a waiting run may start, by the queue's own estimate.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Starts {
    /// At its next look at the queue.
    Now,
    /// What must end first is past its usual time.
    Soon,
    /// Not before so long.
    In(u64),
    Unknown,
}

pub(super) fn starts(w: &Waiting, gone: u64) -> Starts {
    match w.estimate_ms.map(|ms| ms.saturating_sub(gone)) {
        _ if w.kind.is_none() => Starts::Now,
        Some(0) => Starts::Soon,
        Some(ms) => Starts::In(ms),
        None => Starts::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::story;
    use fastgate_status::Part;

    fn queue() -> QueueView {
        match story().queue {
            Part::Read(q) => q,
            _ => panic!("the story has its queue"),
        }
    }

    #[test]
    fn a_run_goes_on_between_two_readings_but_not_past_the_next() {
        let q = queue();
        let at = q.clock.read_at_ms;
        assert_eq!(gone(&q, at + 400), 400);
        assert_eq!(gone(&q, at + 60_000), 1_000, "a late reading stands still");
        assert_eq!(gone(&q, at - 5), 0, "a clock that was set back");
    }

    #[test]
    fn a_run_is_late_only_from_a_whole_second_on() {
        let mut run = queue().running[2].clone();
        run.usual_ms = Some(30_000);
        run.running_ms = 30_900;
        assert_eq!(left(&run, 0), Left::For(0));
        assert_eq!(left(&run, 100), Left::Over(1_000));
        run.holder_alive = false;
        assert_eq!(left(&run, 0), Left::Unknown, "nothing will end it");
    }

    #[test]
    fn a_start_that_the_queue_cannot_time_is_unknown_and_not_soon() {
        let mut wait = queue().waiting[0].clone();
        assert_eq!(starts(&wait, 700), Starts::In(27_300));
        wait.estimate_ms = Some(400);
        assert_eq!(starts(&wait, 700), Starts::Soon);
        wait.estimate_ms = None;
        assert_eq!(starts(&wait, 700), Starts::Unknown);
        wait.kind = None;
        assert_eq!(starts(&wait, 700), Starts::Now);
    }
}
