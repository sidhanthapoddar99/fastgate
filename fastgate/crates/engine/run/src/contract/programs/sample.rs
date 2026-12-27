//! Draw only from programs with a matching pass.
use crate::contract::CasePriority;
use fastgate_schedule::run_table::Allowance;

/// A CTest program has no individual memory reading. Charge the same
/// amount as the queue budgets for an unmeasured thread. An unknown
/// allowance cannot justify grouping programs.
fn group_size(threads: u32, memory: Option<Allowance>) -> usize {
    let Some(room) = memory else { return 1 };
    let funded = room.memory / Allowance::THREAD_MEMORY;
    u64::from(threads).min(funded).max(1) as usize
}

/// Give every matching program one chance, even on small edits. Sharing
/// that draw among similar durations makes long rechecks overlap. A case
/// that must run alone or has no timing keeps its own independent draw.
pub(super) fn checks<'a>(
    hits: impl Iterator<Item = (usize, &'a str)>,
    history: &[CasePriority],
    threads: u32,
    memory: Option<Allowance>,
    independent: impl Fn(usize) -> bool,
    mut draw: impl FnMut() -> bool,
) -> Vec<usize> {
    let width = group_size(threads, memory);
    let mut hits = hits.peekable();
    if width == 1 || history.is_empty() || hits.peek().is_none() {
        return hits.filter_map(|(i, _)| draw().then_some(i)).collect();
    }
    let times: std::collections::HashMap<_, _> = history
        .iter()
        .filter_map(|case| Some((case.case.0.as_str(), case.p95?)))
        .collect();
    let mut timed = Vec::new();
    let mut checked = Vec::new();
    for (i, name) in hits {
        if let Some(&elapsed) = times.get(name)
            && independent(i)
        {
            timed.push((std::cmp::Reverse(elapsed), i));
        } else if draw() {
            checked.push(i);
        }
    }
    timed.sort_unstable();
    for group in timed.chunks(width) {
        if draw() {
            checked.extend(group.iter().map(|(_, i)| *i));
        }
    }
    checked
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CaseId;
    use std::time::Duration;

    fn priority(name: &str, ms: u64) -> CasePriority {
        CasePriority {
            case: CaseId(name.to_owned()),
            p95: Some(Duration::from_millis(ms)),
            last_failed: false,
        }
    }

    fn decisions(threads: u32, gib: u64) -> Vec<Vec<usize>> {
        let history = [
            priority("short", 8),
            priority("slow", 2000),
            priority("medium", 500),
            priority("locked", 1700),
            priority("long", 1900),
        ];
        let names = ["short", "slow", "medium", "locked", "long", "unknown"];
        let room = Allowance {
            memory: gib << 30,
            most: None,
        };
        let mut picked = Vec::new();
        for chosen in 0..100 {
            let mut i = 0;
            let checks = checks(
                names.into_iter().enumerate(),
                &history,
                threads,
                Some(room),
                |at| at != 3,
                || {
                    i += 1;
                    i == chosen + 1
                },
            );
            if !checks.is_empty() {
                picked.push(checks);
            }
        }
        picked.sort();
        picked
    }

    #[test]
    fn program_rechecks_draw_each_pass_once_in_a_hundred_and_slow_passes_together() {
        let picked = decisions(2, 32);
        assert_eq!(picked, [vec![1, 4], vec![2, 0], vec![3], vec![5]]);
        let mut all: Vec<_> = picked.into_iter().flatten().collect();
        all.sort_unstable();
        assert_eq!(all, (0..6).collect::<Vec<_>>());
    }

    #[test]
    fn program_rechecks_are_bounded_by_both_memory_and_threads() {
        assert_eq!(decisions(16, 4), [vec![1, 4], vec![2, 0], vec![3], vec![5]]);
        assert_eq!(decisions(16, 2).len(), 6);
        assert_eq!(decisions(1, 32).len(), 6);
    }
}
