//! Changes over time and resource pressure for targets, cases and native units.

use super::*;

/// Three runs on each side keep a one-off slow sample out of the trend.
const TREND_WINDOW: usize = 3;
/// A quarter above the older median is a visible regression.
const TREND_MIN_GROWTH_BP: u64 = 2_500;
/// Sub-half-second noise is rarely worth changing the test.
const TREND_MIN_GROWTH_MS: u64 = 500;
/// Avoid calling a couple of contrasting attempts a distribution.
const VARIANCE_MIN_SAMPLES: usize = 5;
/// A p95 of at least twice the median is a large swing.
const VARIANCE_MIN_SPREAD_BP: u64 = 20_000;
/// Ignore noisiness that costs less than half a second at the high end.
const VARIANCE_MIN_SPREAD_MS: u64 = 500;
/// A megabyte of output from one case or unit is enough to investigate.
const LOG_LARGE_BYTES: u64 = 1024 * 1024;
/// One case taking a quarter of the run report's capture allowance can hide other failures.
const CASE_LOG_LARGE_BYTES: u64 = 64 * 1024;
/// At least three prior samples give the current output a useful baseline.
const LOG_BASELINE_SAMPLES: usize = 3;
/// Fifty percent growth separates a new source of output from ordinary noise.
const LOG_MIN_GROWTH_BP: u64 = 5_000;
/// Ignore large ratios on otherwise small logs.
const LOG_MIN_GROWTH_BYTES: u64 = 256 * 1024;
/// This rise is visible within the run report's shared cap for case output.
const CASE_LOG_MIN_GROWTH_BYTES: u64 = 16 * 1024;
/// Alert while there is still room to act before the grant becomes a hard limit.
const MEMORY_NEAR_CAP_BP: u64 = 8_500;

pub(super) fn detect(target: &Target, found: &mut Vec<Insight>) {
    found.extend(trend(target));
    found.extend(variance(target, None, &target.own));
    found.extend(logs(target, None, &target.log_bytes));
    found.extend(memory(target));
    found.extend(strongest_case(target, |case| {
        variance(target, Some(&case.name), &Own::exact(&case.timings_ms))
    }));
    found.extend(strongest_case(target, |case| {
        logs(target, Some(&case.name), &case.log_bytes)
    }));
}

fn strongest_case(target: &Target, signal: impl Fn(&Case) -> Option<Insight>) -> Option<Insight> {
    target
        .cases
        .iter()
        .filter_map(signal)
        .max_by(|a, b| a.strength.cmp(&b.strength).then(a.subject.cmp(&b.subject)))
}

/// A target that waited longer for others did not get slower, so the least that the recent runs can
/// have taken is held against the most that the older ones can have. Never asked of one case: its
/// time swings so much with the load of the machine that a rise says no more than chance.
fn trend(target: &Target) -> Option<Insight> {
    let recent = median(target.own.least_ms.get(..TREND_WINDOW)?)?;
    let older = median(target.own.most_ms.get(TREND_WINDOW..2 * TREND_WINDOW)?)?;
    let growth = recent.checked_sub(older)?;
    let rate = basis_points(growth, older)?;
    (growth >= TREND_MIN_GROWTH_MS && rate >= TREND_MIN_GROWTH_BP).then(|| {
        Insight::new(
            TREND,
            target.unit(),
            None,
            [
                ("recent_median_ms", recent),
                ("older_median_ms", older),
                ("growth_bp", rate),
                ("runs_per_window", count(TREND_WINDOW)),
            ],
            rate,
            format!(
                "Investigate the slowdown in {}. The recent median rose from {} to {}.",
                printable(&target.name),
                seconds(older),
                seconds(recent),
            ),
        )
    })
}

fn variance(target: &Target, subject: Option<&str>, own: &Own) -> Option<Insight> {
    let mut least = latest(&own.least_ms).to_vec();
    if least.len() < VARIANCE_MIN_SAMPLES {
        return None;
    }
    let median = median(&own.most_ms[..least.len()])?;
    least.sort_unstable();
    let p95 = least[(least.len() * 95).div_ceil(100) - 1];
    let spread = basis_points(p95, median)?;
    (spread >= VARIANCE_MIN_SPREAD_BP && p95.saturating_sub(median) >= VARIANCE_MIN_SPREAD_MS)
        .then(|| Insight::new(
            VARIANCE, target.unit(), subject,
            [("median_ms", median), ("p95_ms", p95), ("p95_over_median_bp", spread),
             ("samples", count(least.len()))],
            spread,
            format!(
                "Check {} for real-time waits or load-sensitive setup. Its p95 is {} against a {} median.",
                printable(subject.unwrap_or(&target.name)), seconds(p95), seconds(median),
            ),
        ))
}

fn logs(target: &Target, subject: Option<&str>, history: &[u64]) -> Option<Insight> {
    let (newest, prior) = latest(history).split_first()?;
    let older = (prior.len() >= LOG_BASELINE_SAMPLES)
        .then(|| median(prior))
        .flatten();
    let (large, min_growth, description) = if subject.is_some() {
        (
            CASE_LOG_LARGE_BYTES,
            CASE_LOG_MIN_GROWTH_BYTES,
            "captured output",
        )
    } else {
        (LOG_LARGE_BYTES, LOG_MIN_GROWTH_BYTES, "output")
    };
    let growth = older.and_then(|base| log_growth(*newest, base, min_growth));
    if *newest < large && growth.is_none() {
        return None;
    }
    let mut insight = Insight::new(
        LOGS,
        target.unit(),
        subject,
        [("output_bytes", *newest)],
        *newest,
        format!(
            "Quiet {} and keep routine output for failures. Its latest {description} was {} bytes.",
            printable(subject.unwrap_or(&target.name)),
            newest,
        ),
    );
    insight
        .evidence
        .extend(older.map(|base| ("older_output_median_bytes".into(), base)));
    insight
        .evidence
        .extend(growth.map(|bytes| ("growth_bytes".into(), bytes)));
    Some(insight)
}

fn log_growth(newest: u64, older: u64, minimum: u64) -> Option<u64> {
    let delta = newest.checked_sub(older)?;
    (delta >= minimum
        && (older == 0 || basis_points(delta, older).is_some_and(|rate| rate >= LOG_MIN_GROWTH_BP)))
    .then_some(delta)
}

fn memory(target: &Target) -> Option<Insight> {
    let memory = target.memory.as_ref()?;
    let used = basis_points(memory.peak_bytes, memory.grant_bytes)?;
    if used < MEMORY_NEAR_CAP_BP {
        return None;
    }
    let mut insight = Insight::new(
        MEMORY,
        target.unit(),
        None,
        [
            ("peak_bytes", memory.peak_bytes),
            ("grant_bytes", memory.grant_bytes),
            ("share_bp", used),
        ],
        used,
        format!(
            "Review the memory share for {}. Its peak reached {} of its grant. Reduce concurrent work or raise the share if the host has room.",
            printable(&target.name),
            percent(used),
        ),
    );
    insight.evidence.extend(tmpfs(memory));
    Some(insight)
}

fn tmpfs(memory: &MemorySample) -> impl Iterator<Item = (String, u64)> {
    // These describe the same sample. Shmem already contributes to the cgroup peak.
    [
        ("tmpdir_peak_bytes", memory.tmpdir_peak_bytes),
        ("tmpdir_limit_bytes", memory.tmpdir_limit_bytes),
        ("scratch_peak_bytes", memory.scratch_peak_bytes),
        ("scratch_limit_bytes", memory.scratch_limit_bytes),
        ("shmem_peak_bytes", memory.shmem_peak_bytes),
    ]
    .into_iter()
    .filter_map(|(name, value)| value.map(|value| (name.into(), value)))
}
