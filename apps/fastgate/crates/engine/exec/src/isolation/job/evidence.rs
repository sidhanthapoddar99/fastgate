//! Which targets the run Job's commit cap acted on. A Job never says which process met its cap:
//! its limit-violation information only shows that the cap was reached, and the flag stays set
//! once it is. So the coordinator samples it, and each target is judged by whether it ran inside
//! the span where the flag first turned on: after the last clear sample, up to the first set one.
//! A commit the cap refuses leaves the flag clear, so a clear flag never shows that a failed
//! target was untouched by the cap.

use crate::capabilities::CapEvent;
use std::time::Instant;

/// The run Job's memory-violation flags, as sampled over a run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ViolationWatch {
    last_clear: Option<Instant>,
    first_set: Option<(Instant, u64)>,
    latest: Option<Instant>,
}

/// How a target ended, as far as its cap evidence needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    Passed,
    Failed,
}

impl ViolationWatch {
    /// Notes one sample taken at `at`: `Some(limit)` when the Job showed its commit cap reached.
    pub fn note(&mut self, at: Instant, reached: Option<u64>) {
        if self.latest.is_some_and(|latest| at < latest) {
            return;
        }
        self.latest = Some(at);
        match (reached, self.first_set) {
            (None, None) => self.last_clear = Some(at),
            (Some(limit), None) => self.first_set = Some((at, limit)),
            (_, Some(_)) => {}
        }
    }

    /// How the cap acted on a target that ran from `start` to `end` and then `ended` so. A target
    /// whose run reaches into the span where the flag turned on was running when the cap was
    /// reached. A target that failed after it was set already cannot be judged, because the flag
    /// never clears; one that passed was not stopped by it.
    pub fn attribute(&self, start: Instant, end: Instant, ended: Ended) -> CapEvent {
        if self.latest.is_none_or(|latest| latest < end) {
            return CapEvent::Unknown(
                "the run's commit cap was not read after this target ended".into(),
            );
        }
        let Some((set, limit)) = self.first_set else {
            return CapEvent::None;
        };
        let after_clear = self.last_clear.is_none_or(|clear| end > clear);
        if start < set && after_clear {
            return CapEvent::ReachedDuring { bytes: limit };
        }
        match (start >= set, ended) {
            (true, Ended::Failed) => CapEvent::Unknown(
                "the run's commit cap was already reached before this target started".into(),
            ),
            _ => CapEvent::None,
        }
    }

    /// What a Job can show about the cap and a target judged by [`Self::attribute`]. A failed
    /// target the flag does not mark is unknown, not untouched, because a refused commit leaves
    /// the flag clear.
    pub fn shown(&self, start: Instant, end: Instant, ended: Ended) -> CapEvent {
        match (self.attribute(start, end, ended), ended) {
            (CapEvent::None, Ended::Failed) => CapEvent::Unknown(
                "a Job does not show whether its commit cap refused this target a commit".into(),
            ),
            (event, _) => event,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const LIMIT: u64 = 4 << 30;

    fn at(base: Instant, secs: u64) -> Instant {
        base + Duration::from_secs(secs)
    }

    /// Clear at 0, 2 and 4 seconds, set from 6 on.
    fn watch(base: Instant) -> ViolationWatch {
        let mut watch = ViolationWatch::default();
        for secs in [0, 2, 4] {
            watch.note(at(base, secs), None);
        }
        for secs in [6, 8, 20] {
            watch.note(at(base, secs), Some(LIMIT));
        }
        watch
    }

    #[test]
    fn a_target_running_when_the_flag_turned_on_reached_the_cap() {
        let base = Instant::now();
        let watch = watch(base);
        for (start, end) in [(1, 5), (5, 7), (1, 10), (3, 9)] {
            for ended in [Ended::Failed, Ended::Passed] {
                assert_eq!(
                    watch.attribute(at(base, start), at(base, end), ended),
                    CapEvent::ReachedDuring { bytes: LIMIT },
                    "{start}..{end} {ended:?}"
                );
            }
        }
    }

    #[test]
    fn a_target_that_ended_before_the_last_clear_sample_saw_no_cap() {
        let base = Instant::now();
        let watch = watch(base);
        assert_eq!(
            watch.attribute(at(base, 0), at(base, 4), Ended::Failed),
            CapEvent::None
        );
    }

    #[test]
    fn a_failure_after_the_flag_was_set_cannot_be_judged() {
        let base = Instant::now();
        let watch = watch(base);
        let failed = watch.attribute(at(base, 6), at(base, 8), Ended::Failed);
        assert!(matches!(failed, CapEvent::Unknown(why) if why.contains("already reached")));
        assert_eq!(
            watch.attribute(at(base, 7), at(base, 8), Ended::Passed),
            CapEvent::None
        );
    }

    #[test]
    fn no_sample_after_the_end_is_unknown_not_none() {
        let base = Instant::now();
        let mut watch = ViolationWatch::default();
        watch.note(at(base, 1), None);
        let read = watch.attribute(at(base, 0), at(base, 2), Ended::Failed);
        assert!(matches!(read, CapEvent::Unknown(why) if why.contains("not read")));
        watch.note(at(base, 2), None);
        assert_eq!(
            watch.attribute(at(base, 0), at(base, 2), Ended::Failed),
            CapEvent::None
        );
    }

    #[test]
    fn a_flag_set_on_the_first_sample_covers_every_target_before_it() {
        let base = Instant::now();
        let mut watch = ViolationWatch::default();
        watch.note(at(base, 3), Some(LIMIT));
        assert_eq!(
            watch.attribute(at(base, 0), at(base, 1), Ended::Failed),
            CapEvent::ReachedDuring { bytes: LIMIT }
        );
    }

    #[test]
    fn a_failed_target_the_flag_does_not_mark_is_unknown_and_a_passed_one_untouched() {
        let base = Instant::now();
        let watch = watch(base);
        let failed = watch.shown(at(base, 0), at(base, 4), Ended::Failed);
        assert!(matches!(failed, CapEvent::Unknown(why) if why.contains("refused")));
        assert_eq!(
            watch.shown(at(base, 0), at(base, 4), Ended::Passed),
            CapEvent::None
        );
        assert_eq!(
            watch.shown(at(base, 1), at(base, 5), Ended::Failed),
            CapEvent::ReachedDuring { bytes: LIMIT }
        );
    }

    #[test]
    fn a_late_sample_out_of_order_changes_nothing() {
        let base = Instant::now();
        let mut watch = watch(base);
        let before = watch.clone();
        watch.note(at(base, 5), None);
        assert_eq!(watch, before);
    }
}
