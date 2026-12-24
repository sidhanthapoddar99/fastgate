//! The one test that a target waits for at its end. Where the runner says when each test starts and
//! ends, that is measured, and nothing has to be worked out from the times of the tests.

use super::*;

/// Fewer full runs that say which test ended last are no habit of the target.
const MIN_RUNS: usize = 5;
/// A target that ends less than two seconds earlier is not worth a change of a test.
const MIN_ALONE_MS: u64 = 2_000;
/// Less than a tenth of the target is within what one run differs from the next.
const MIN_SHARE_BP: u64 = 1_000;

/// Evidence: how long the test ran after every other one had ended.
pub(super) const ALONE: &str = "alone_ms";

/// `None` when too few runs say which test ended last.
pub(super) fn known(target: &Target) -> Option<Vec<(&Ran, &str, u64)>> {
    let last = target.latest().filter_map(|run| {
        let (case, alone) = run.tests.last.as_ref()?;
        Some((run, case.as_str(), whole_ms(*alone)))
    });
    let last: Vec<_> = last.collect();
    (last.len() >= MIN_RUNS).then_some(last)
}

pub(super) fn detect(target: &Target, known: &[(&Ran, &str, u64)]) -> Option<Insight> {
    let mut cases = BTreeMap::<&str, Vec<u64>>::new();
    for (_, case, alone) in known {
        cases.entry(case).or_default().push(*alone);
    }
    let (case, alone) = cases.into_iter().max_by_key(|(_, runs)| runs.len())?;
    let median_alone = median(&alone)?;
    let wall = median(latest(&target.wall_ms))?;
    if alone.len() * 2 <= known.len()
        || median_alone < MIN_ALONE_MS
        || basis_points(median_alone, wall)? < MIN_SHARE_BP
    {
        return None;
    }
    Some(Insight::new(
        LONG_POLE,
        target.unit(),
        Some(case),
        [
            (ALONE, median_alone),
            ("last_runs", count(alone.len())),
            ("runs", count(known.len())),
            ("target_median_wall_ms", wall),
        ],
        median_alone,
        format!(
            "Split {}, or shorten what it waits for. It ended last in {} of {}, and ran on for {} \
             after every other test had ended.",
            printable(case),
            alone.len(),
            over(known.iter().map(|(run, ..)| *run)),
            duration(median_alone),
        ),
    ))
}
