//! The ordinary order fits most grants. On a conflict, search only
//! distinct sets of services. Jobs with identical sets can run together
//! in sequence wherever their largest private allocation fits.
use super::{JobId, Requests};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn fitting(jobs: &Requests, limit: usize) -> Result<Option<Vec<JobId>>, String> {
    if jobs.is_empty() || jobs.iter().any(|(_, c)| c.shared.len() + c.private > limit) {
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
        for name in *names {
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
                for name in group.0 {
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

fn solve(groups: &[Group<'_>], limit: usize) -> Result<Option<Vec<JobId>>, String> {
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
        let next = (*first..groups.len()).find(|&i| {
            let (shared, (private, _)) = &groups[i];
            !used[i] && live.union(shared).count() + private <= limit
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
                    "could not prove a complete order within {limit} resource slots"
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

type Group<'a> = (&'a BTreeSet<String>, (usize, Vec<&'a JobId>));

fn live_services(groups: &[Group<'_>], used: &[bool]) -> BTreeSet<String> {
    let mut opened = BTreeSet::new();
    let mut needed = BTreeSet::new();
    for ((names, _), done) in groups.iter().zip(used) {
        let set = if *done { &mut opened } else { &mut needed };
        set.extend(names.iter().cloned());
    }
    opened.retain(|name| needed.contains(name));
    opened
}
