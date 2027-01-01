//! The words for what a run, or all runs together, may use of the computer and do use.

use fastgate_base::allowance::{MemoryUse, ThreadUse};
use fastgate_base::format::bytes;

pub(super) fn busy(value: Option<f64>) -> String {
    value.map_or_else(|| "busy unknown".to_owned(), |n| format!("{n:.1} busy"))
}

/// `28 maximum, 16 allowed now, 11.4 busy, 71% used, held back by memory`.
pub(super) fn threads(it: &ThreadUse) -> String {
    let busy = busy(it.busy);
    let mut text = if it.allowed_now > it.maximum {
        format!(
            "{} budget, {} in run limits, {busy}",
            it.maximum, it.allowed_now
        )
    } else {
        format!(
            "{} maximum, {} allowed now, {busy}",
            it.maximum, it.allowed_now
        )
    };
    // Where no run has a thread, there is nothing to have used.
    if it.allowed_now > 0 {
        let used = it.used.map(|part| format!(", {:.0}% used", part * 100.0));
        text.push_str(used.as_deref().unwrap_or(", used unknown"));
    }
    if it.allowed_now > it.maximum {
        text.push_str(&format!(
            "\n  Run limits total {} above the budget. Runs can share idle threads.",
            it.allowed_now - it.maximum
        ));
    }
    if let Some(why) = it.held_back() {
        text.push_str(&format!(", held back by {}", why.words()));
    }
    text
}

/// `48.0 GiB maximum, 24.0 GiB allowed now, 11.2 GiB in use`.
pub(super) fn memory(it: &MemoryUse) -> String {
    let in_use = it.in_use.map_or_else(
        || "use unknown".to_owned(),
        |used| format!("{} in use", bytes(used)),
    );
    format!(
        "{} maximum, {} allowed now, {in_use}",
        bytes(it.maximum),
        bytes(it.allowed_now)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_base::allowance::HeldBack;

    const GIB: u64 = 1 << 30;

    /// The numbers of a run that started on 4 threads and grew to 16.
    fn grown() -> ThreadUse {
        ThreadUse {
            maximum: 28,
            allowed_now: 16,
            busy: Some(11.4),
            used: Some(0.71),
            held_back_by: Some(HeldBack::Memory),
        }
    }

    #[test]
    fn a_run_says_how_many_threads_it_may_use_and_why_not_more() {
        let mut it = grown();
        let numbers = "28 maximum, 16 allowed now, 11.4 busy, 71% used";
        assert_eq!(threads(&it), format!("{numbers}, held back by memory"));
        it.held_back_by = Some(HeldBack::OtherRuns);
        assert_eq!(threads(&it), format!("{numbers}, held back by other runs"));
        it.held_back_by = Some(HeldBack::OwnTests);
        let own = format!("{numbers}, held back by its own tests");
        assert_eq!(threads(&it), own);
        it.held_back_by = None;
        assert_eq!(threads(&it), numbers, "nobody knows why");
    }

    /// Its own tests had no use for more than it got, which its maximum says.
    #[test]
    fn a_run_with_all_it_asked_for_gives_no_reason() {
        let mut it = grown();
        (it.maximum, it.held_back_by) = (16, Some(HeldBack::OwnTests));
        let said = "16 maximum, 16 allowed now, 11.4 busy, 71% used";
        assert_eq!(threads(&it), said);
    }

    #[test]
    fn what_nobody_measured_is_unknown_and_never_0() {
        let mut it = grown();
        (it.busy, it.used, it.held_back_by) = (None, None, None);
        let said = "28 maximum, 16 allowed now, busy unknown, used unknown";
        assert_eq!(threads(&it), said);
        let mut held = MemoryUse {
            maximum: 48 * GIB,
            allowed_now: 24 * GIB,
            in_use: Some(11 * GIB),
        };
        let said = "48.0 GiB maximum, 24.0 GiB allowed now, 11.0 GiB in use";
        assert_eq!(memory(&held), said);
        held.in_use = None;
        let said = "48.0 GiB maximum, 24.0 GiB allowed now, use unknown";
        assert_eq!(memory(&held), said);
    }

    #[test]
    fn a_computer_without_a_run_has_used_nothing() {
        let idle = ThreadUse {
            maximum: 28,
            busy: Some(0.0),
            ..Default::default()
        };
        assert_eq!(threads(&idle), "28 maximum, 0 allowed now, 0.0 busy");
    }
}
