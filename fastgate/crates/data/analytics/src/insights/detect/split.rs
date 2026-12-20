//! A large test target whose cases fall into several groups can be split into smaller targets. A
//! smaller target reruns only when its own inputs change, and smaller targets spread over the
//! machine and the queue, so the advice names the groups that would split it and the time each
//! holds.

use super::*;

/// A target whose median run takes a minute is large enough for its split to matter.
const SPLIT_MIN_WALL_MS: u64 = 60_000;
/// Above this share one group is the target, and moving it out is the concentration advice.
const SPLIT_MAX_LARGEST_BP: u64 = 7_000;
/// The groups a message names; the rest are counted.
const SPLIT_NAMED: usize = 4;

/// The advice to split `target`, when it is large and its case time spreads over its groups.
pub(super) fn detect(target: &Target) -> Option<Insight> {
    let wall = median(latest(&target.wall_ms)).filter(|ms| *ms >= SPLIT_MIN_WALL_MS)?;
    let mut groups = BTreeMap::<&str, u64>::new();
    for case in &target.cases {
        if let Some(ms) = median(latest(&case.timings_ms)) {
            let time = groups.entry(group(&case.name)).or_default();
            *time = time.saturating_add(ms);
        }
    }
    let mut groups: Vec<(&str, u64)> = groups.into_iter().collect();
    groups.sort_by(|(a, a_ms), (b, b_ms)| b_ms.cmp(a_ms).then(a.cmp(b)));
    let total = sum(groups.iter().map(|(_, ms)| *ms));
    if groups.len() < 2 {
        return None;
    }
    let (_, largest) = groups[0];
    let largest_share = basis_points(largest, total)?;
    if largest_share > SPLIT_MAX_LARGEST_BP {
        return None;
    }
    Some(Insight::new(
        SPLIT,
        target.unit(),
        None,
        [
            ("target_median_wall_ms", wall),
            ("total_case_ms", total),
            ("groups", count(groups.len())),
            ("largest_group_ms", largest),
            ("largest_share_bp", largest_share),
        ],
        wall,
        format!(
            "Split {} into smaller targets by its test groups. Its median run takes {}, and its case time spreads over {} groups: {}.",
            printable(&target.name),
            seconds(wall),
            groups.len(),
            named(&groups, total),
        ),
    ))
}

/// A case's group: the group of its ID, such as its test program, file or package, with the
/// first part of its own name when that name has `::` parts, such as a Rust module.
fn group(id: &str) -> &str {
    let Some((owner, name)) = id.split_once(' ') else {
        return id.split_once("::").map_or(id, |(first, _)| first);
    };
    match name.find("::") {
        Some(end) => &id[..owner.len() + 1 + end],
        None => owner,
    }
}

/// The largest groups, each with its time and share, and how many more there are.
fn named(groups: &[(&str, u64)], total: u64) -> String {
    let each = groups.iter().take(SPLIT_NAMED).map(|(name, ms)| {
        let share = basis_points(*ms, total).map_or_else(String::new, percent);
        format!("{} {} ({share})", printable(name), seconds(*ms))
    });
    let mut said: Vec<String> = each.collect();
    if let Some(more) = groups.len().checked_sub(SPLIT_NAMED).filter(|n| *n > 0) {
        said.push(format!("{more} more"));
    }
    said.join(", ")
}

/// One target, one split advice: when the split of a target is advised, its advice to move one
/// group out and its gate's advice to split it become part of that one, so the same change is
/// not listed three times. Their numbers stay, under their own names.
pub(super) fn fold(found: &mut Vec<Insight>) {
    let split: Vec<String> = found
        .iter()
        .filter(|f| f.code == SPLIT)
        .map(|f| f.target.clone())
        .collect();
    let folded = |f: &Insight| {
        let same = split.contains(&f.target);
        same && (f.code == CONCENTRATION && f.kind == UnitKind::Test || f.code == IMBALANCE)
    };
    let (kept, gone): (Vec<Insight>, Vec<Insight>) =
        std::mem::take(found).into_iter().partition(|f| !folded(f));
    *found = kept;
    for into in found.iter_mut().filter(|f| f.code == SPLIT) {
        for from in gone.iter().filter(|f| f.target == into.target) {
            let prefix = if from.code == IMBALANCE {
                "gate"
            } else {
                "group"
            };
            for (key, value) in &from.evidence {
                into.evidence
                    .entry(format!("{prefix}_{key}"))
                    .or_insert(*value);
            }
        }
    }
}
