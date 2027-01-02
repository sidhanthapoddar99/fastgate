//! Fund only likely growth, in addition to the memory kept for the disk build.

use super::{Capacity, Lease};
use fastgate_schedule::Limits;

/// The least useful growth request for an unmeasured checkout.
const LEAST: u64 = 256 << 20;

pub(super) fn available(
    lease: &Lease,
    capacity: Capacity,
    limits: Limits,
    budget: u64,
) -> Result<u64, String> {
    let who = &lease.record().ticket.who;
    let peak = lease.store().build_peak(&who.project, capacity.jobs);
    let grant = capacity.memory.min(lease.runner_memory());
    let estimate = || {
        let (held, previous) =
            fastgate_queue::builds::recorded_sizes(lease.store(), Some(&who.worktree)).ok()?;
        Some(expected(budget, held, previous))
    };
    surplus(grant, peak, budget, estimate, |minimum, wanted| {
        Some(lease.loans(&limits)?.fund_build(lease, minimum..=wanted))
    })
}

fn padded(bytes: u64) -> u64 {
    bytes.saturating_add(bytes.div_ceil(4))
}

fn expected(budget: u64, held: u64, previous: Option<u64>) -> u64 {
    let estimate = previous.map_or(LEAST, padded);
    estimate.min(budget.saturating_sub(held))
}

fn surplus(
    grant: u64,
    peak: Option<u64>,
    budget: u64,
    estimate: impl FnOnce() -> Option<u64>,
    fund: impl FnOnce(u64, u64) -> Option<u64>,
) -> Result<u64, String> {
    let peak = peak
        .filter(|n| *n > 0)
        .ok_or("no measured disk build for this project")?;
    let kept = padded(peak);
    let demand = if grant.saturating_sub(kept) >= budget {
        0
    } else {
        estimate().unwrap_or(0)
    };
    let wanted = kept.saturating_add(demand).saturating_sub(grant);
    let least = if demand == 0 {
        LEAST
    } else {
        demand.min(LEAST)
    };
    let minimum = kept.saturating_add(least).saturating_sub(grant).max(1);
    let extra = if wanted < minimum {
        0
    } else {
        fund(minimum, wanted).unwrap_or(0)
    };
    let spare = grant.saturating_add(extra).saturating_sub(kept);
    if spare < least {
        return Err(
            "the grant has no memory to spare above the disk build's peak and margin".into(),
        );
    }
    Ok(spare)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_schedule::run_table::Allowance;
    #[test]
    fn copies_fit_only_above_a_measured_peak_and_its_margin() {
        let gib = 1 << 30;
        let surplus =
            |grant, peak| super::surplus(grant, peak, 25 * gib, || Some(25 * gib), |_, _| None);
        assert!(surplus(32 * gib, None).is_err());
        assert!(surplus(32 * gib, Some(26 * gib)).is_err());
        assert_eq!(surplus(32 * gib, Some(12 * gib)), Ok(17 * gib));
    }

    #[test]
    fn a_shared_grant_keeps_the_measured_margin_before_files_can_use_machine_room() {
        let gib = 1 << 30;
        let offer = |bytes| {
            surplus(
                16 * gib,
                Some(16 * gib),
                8 * gib,
                || Some(8 * gib),
                |minimum, wanted| {
                    assert_eq!(minimum, 4 * gib + LEAST);
                    assert_eq!(wanted, 12 * gib);
                    Some(bytes)
                },
            )
        };
        assert!(offer(4 * gib).is_err());
        assert_eq!(offer(6 * gib), Ok(2 * gib));
    }

    #[test]
    fn the_compilers_and_tests_keep_the_same_width_with_a_ram_folder() {
        let disk = Allowance {
            memory: 32 << 30,
            most: Some(2 << 30),
        };
        let shared = Capacity::beside(disk, 16);
        assert_eq!(shared.jobs, 16);
        assert_eq!(Capacity::alone(disk, 16).jobs, 16);
        assert_eq!(
            surplus(
                shared.memory,
                Some(12 << 30),
                1 << 30,
                || panic!("already funded"),
                |_, _| panic!("already funded")
            ),
            Ok(17 << 30)
        );
        assert_eq!(disk.width(16, fastgate_lang_rust::jobs::CASE_BYTES), 16);
    }

    #[test]
    fn a_small_build_does_not_request_the_whole_cache() {
        let gib = 1 << 30;
        let ask = |held, previous| expected(25 * gib, held, previous);
        assert_eq!(ask(0, None), LEAST);
        assert_eq!(ask(0, Some(4 << 20)), 5 << 20);
        let small = surplus(
            5 * gib,
            Some(4 * gib),
            25 * gib,
            || Some(ask(0, Some(4 << 20))),
            |min, max| {
                assert_eq!((min, max), (5 << 20, 5 << 20));
                Some(max)
            },
        );
        assert_eq!(small, Ok(5 << 20));
        assert_eq!(ask(6 * gib, Some(4 * gib)), 5 * gib);
        assert_eq!(ask(23 * gib, Some(4 * gib)), 2 * gib);
        assert_eq!(ask(25 * gib, Some(4 * gib)), 0);
    }
}
