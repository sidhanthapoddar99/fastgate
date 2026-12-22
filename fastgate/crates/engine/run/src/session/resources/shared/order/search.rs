//! The ordinary order fits most grants. On a conflict, search only
//! distinct sets of services. Jobs with identical sets can run together
//! in sequence wherever their largest private allocation fits.
use super::{JobId, Requests, Sizes, sum};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn fitting(jobs: &Requests, limit: u64) -> Result<Option<Vec<JobId>>, String> {
    if jobs.is_empty() || jobs.iter().any(|(_, c)| c.bytes() > limit) {
        return Ok(None);
    }
    let mut groups = BTreeMap::new();
    for (id, claim) in jobs {
        let (private, members) = groups.entry(&claim.shared).or_insert((0, Vec::new()));
        *private = (*private).max(claim.private);
        members.push(id);
    }
    let groups: Vec<_> = groups.into_iter().collect();
    let mut result = Vec::new();
    for component in connected(groups) {
        let Some(order) = solve(&component, limit)? else {
            return Ok(None);
        };
        result.extend(order);
    }
    Ok(Some(result))
}

// Disconnected jobs can always run in sequence. Avoid exploring all
// subsets of unrelated work when one service group needs backtracking.
fn connected(groups: Vec<Group<'_>>) -> Vec<Vec<Group<'_>>> {
    let mut users = BTreeMap::new();
    for (id, (names, _)) in groups.iter().enumerate() {
        for name in names.keys() {
            users.entry(name).or_insert_with(Vec::new).push(id);
        }
    }
    let mut remaining: Vec<_> = groups.into_iter().map(Some).collect();
    let mut components = Vec::new();
    for root in 0..remaining.len() {
        if remaining[root].is_none() {
            continue;
        }
        let mut stack = vec![root];
        let mut component = Vec::new();
        while let Some(id) = stack.pop() {
            if let Some(group) = remaining[id].take() {
                for name in group.0.keys() {
                    if let Some(ids) = users.remove(name) {
                        stack.extend(ids);
                    }
                }
                component.push(group);
            }
        }
        components.push(component);
    }
    components
}

fn solve(groups: &[Group<'_>], limit: u64) -> Result<Option<Vec<JobId>>, String> {
    let mut path: Vec<usize> = Vec::new();
    let mut choices = vec![0];
    let mut used = vec![false; groups.len()];
    let mut failed = BTreeSet::new();
    while let Some(first) = choices.last_mut() {
        if path.len() == groups.len() {
            let mut jobs = Vec::new();
            for index in path {
                let (_, (_, members)) = &groups[index];
                jobs.extend(members.iter().copied().cloned());
            }
            return Ok(Some(jobs));
        }
        let live = live_services(groups, &used);
        let held = sum(&live);
        let next = (*first..groups.len()).find(|&i| {
            let (shared, (private, _)) = &groups[i];
            let new = shared.iter().filter(|(name, _)| !live.contains_key(*name));
            let needed = new.fold(held.saturating_add(*private), |sum, (_, bytes)| {
                sum.saturating_add(*bytes)
            });
            !used[i] && needed <= limit
        });
        if let Some(index) = next {
            *first = index + 1;
            used[index] = true;
            if failed.contains(&used) {
                used[index] = false;
                continue;
            }
            path.push(index);
            choices.push(0);
        } else {
            // Only remaining clients decide which services stay live.
            // Bound the proof work on pathological graphs before launch.
            if failed.len().saturating_mul(groups.len()) >= 1 << 20 {
                return Err(format!(
                    "could not prove a complete order within {} of container memory",
                    fastgate_base::format::bytes(limit)
                ));
            }
            failed.insert(used.clone());
            choices.pop();
            if let Some(id) = path.pop() {
                used[id] = false;
            }
        }
    }
    Ok(None)
}

type Group<'a> = (&'a Sizes, (u64, Vec<&'a JobId>));

fn live_services(groups: &[Group<'_>], used: &[bool]) -> Sizes {
    let mut opened = Sizes::new();
    let mut needed = BTreeSet::new();
    for ((names, _), done) in groups.iter().zip(used) {
        if *done {
            opened.extend((*names).clone());
        } else {
            needed.extend(names.keys());
        }
    }
    opened.retain(|name, _| needed.contains(name));
    opened
}
