//! A run reserves service slots only for a complete order. A started
//! service stays charged through its last remaining consumer.
mod search;
use fastgate_workspace::config::{JobId, Loaded, keys::resource::Share};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Default)]
pub struct Claim {
    pub shared: BTreeSet<String>,
    pub private: usize,
    /// One fixed allocation per prepared service for the entire lease.
    pub warm: BTreeSet<String>,
    /// Places required by this job and capacity of each named service.
    pub limited: BTreeMap<String, (u32, u32)>,
}

pub struct Order {
    pub jobs: Vec<JobId>,
    pub slots: usize,
    pub parallel: usize,
    warm: BTreeSet<String>,
    peak: Vec<String>,
    alternatives: Requests,
}

type Requests = Vec<(JobId, Claim)>;

fn clients(jobs: &Requests) -> BTreeMap<String, usize> {
    let mut count = BTreeMap::new();
    for (_, claim) in jobs {
        for name in &claim.shared {
            *count.entry(name.clone()).or_insert(0) += 1;
        }
    }
    count
}

impl Order {
    pub fn plan(mut pending: Requests, fixed: bool) -> Result<Self, String> {
        // Reserve the kept services up front. Their copies occupy places,
        // but use only memory already paid for by the service or runner.
        let mut warm = BTreeSet::new();
        for (_, claim) in &mut pending {
            claim.shared.retain(|name| !claim.warm.contains(name));
            warm.append(&mut claim.warm);
        }
        let mut order = Self::ordinary(pending, fixed)?;
        order.parallel = order
            .parallel
            .checked_add(warm.len())
            .ok_or("resource count overflow")?;
        order.slots += warm.len();
        if order.peak.is_empty() {
            order.peak.extend(warm.iter().cloned());
        }
        order.warm = warm;
        Ok(order)
    }

    fn ordinary(mut pending: Requests, fixed: bool) -> Result<Self, String> {
        let left = clients(&pending);
        let parallel = pending
            .iter()
            .try_fold(left.len(), |sum, (_, claim)| sum.checked_add(claim.private))
            .ok_or("resource count overflow")?;
        if fixed {
            return Ok(Self::witness(pending, left, parallel, true));
        }
        let lower = pending
            .iter()
            .map(|(_, c)| c.shared.len() + c.private)
            .max()
            .unwrap_or_default();
        let direct = Self::witness(pending.clone(), left.clone(), parallel, false);
        if direct.slots == lower {
            return Ok(direct);
        }
        // A client joining two services can pin both before a client
        // needing private space runs. Try an end of the group first.
        pending.sort_by_cached_key(|(_, claim)| {
            let pinned = claim.shared.iter().filter(|name| left[*name] > 1).count();
            (pinned, std::cmp::Reverse(claim.private))
        });
        let edge = Self::witness(pending.clone(), left, parallel, false);
        let mut best = if edge.slots < direct.slots {
            edge
        } else {
            direct
        };
        if best.slots > lower {
            best.alternatives = pending;
        }
        Ok(best)
    }

    fn witness(
        mut pending: Requests,
        mut left: BTreeMap<String, usize>,
        parallel: usize,
        fixed: bool,
    ) -> Self {
        let mut live = BTreeMap::<String, String>::new();
        let mut result = Self {
            jobs: Vec::new(),
            slots: 0,
            parallel,
            peak: Vec::new(),
            alternatives: Vec::new(),
            warm: BTreeSet::new(),
        };
        pending.reverse();
        while !pending.is_empty() {
            let (id, claim) = next(&mut pending, &live, fixed);
            for name in &claim.shared {
                live.entry(name.clone())
                    .or_insert_with(|| id.run_name().to_owned());
            }
            let required = live.len() + claim.private;
            if required > result.slots {
                result.slots = required;
                result.peak = live.values().cloned().collect();
                result.peak.push(id.run_name().to_owned());
                result.peak.sort_unstable();
                result.peak.dedup();
            }
            for name in &claim.shared {
                let count = left.get_mut(name).expect("counted consumer");
                *count -= 1;
                if *count == 0 {
                    live.remove(name);
                }
            }
            result.jobs.push(id);
        }
        result
    }

    /// A greedy witness is an upper bound. A hard admission floor must
    /// also allow a smaller order when the bounded search can prove it.
    pub fn minimum(&self) -> usize {
        let Some(lower) = self
            .alternatives
            .iter()
            .map(|(_, c)| c.shared.len() + c.private)
            .max()
        else {
            return self.slots;
        };
        let (mut lo, mut hi) = (lower + self.warm.len(), self.slots);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if self.check(mid).is_ok() {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        hi
    }

    pub fn check(&self, limit: usize) -> Result<(), String> {
        self.fit(limit).map(drop)
    }

    fn fit(&self, limit: usize) -> Result<Option<Vec<JobId>>, String> {
        if self.slots <= limit {
            return Ok(None);
        }
        if let Some(room) = limit.checked_sub(self.warm.len())
            && let Some(jobs) = search::fitting(&self.alternatives, room)?
        {
            return Ok(Some(jobs));
        }
        Err(format!(
            "the order for {} needs {} resource slots to finish, but the grant has {limit}",
            self.peak.join(", "),
            self.slots
        ))
    }
}

/// Preserve an imposed order. Otherwise prefer clients of live services
/// and avoid opening more before their last use.
fn next(pending: &mut Requests, live: &BTreeMap<String, String>, fixed: bool) -> (JobId, Claim) {
    if !fixed && !live.is_empty() {
        let index = pending
            .iter()
            .enumerate()
            .rev()
            .min_by_key(|(_, (_, claim))| {
                let held = claim
                    .shared
                    .iter()
                    .filter(|n| live.contains_key(*n))
                    .count();
                (
                    held == 0,
                    claim.shared.len() - held,
                    std::cmp::Reverse(held),
                )
            })
            .map(|(i, _)| i)
            .expect("nonempty pending");
        let last = pending.len() - 1;
        pending.swap(index, last);
    }
    pending.pop().expect("nonempty pending")
}

/// Register all remaining consumers before acquiring a service. A wave
/// may overlap only a prefix of the order that fits as one allocation.
pub struct Claims {
    order: Vec<JobId>,
    pending: BTreeMap<JobId, Claim>,
    active: BTreeSet<JobId>,
    left: BTreeMap<String, usize>,
    live: BTreeSet<String>,
    warm: BTreeSet<String>,
    limit: usize,
}

impl Claims {
    pub fn new(jobs: Requests, limit: usize, fixed: bool) -> Result<Self, String> {
        let order = Order::plan(jobs.clone(), fixed)?;
        let jobs_order = order.fit(limit)?.unwrap_or(order.jobs);
        Ok(Self {
            order: jobs_order,
            warm: order.warm,
            left: clients(&jobs),
            pending: jobs.into_iter().collect(),
            active: BTreeSet::new(),
            live: BTreeSet::new(),
            limit,
        })
    }

    pub fn includes(&self, id: &JobId) -> bool {
        self.pending.contains_key(id)
    }
    pub fn ready(&self) -> Vec<JobId> {
        let mut live = self.live.union(&self.warm).collect::<BTreeSet<_>>();
        let mut private: usize = self.active.iter().map(|id| self.pending[id].private).sum();
        let mut jobs = Vec::new();
        let mut batches = BTreeMap::<&str, u32>::new();
        for id in &self.active {
            for (name, (needed, _)) in &self.pending[id].limited {
                *batches.entry(name).or_default() += needed;
            }
        }
        for id in &self.order {
            let Some(claim) = self.pending.get(id) else {
                continue;
            };
            if self.active.contains(id) {
                continue;
            }
            if claim.limited.iter().any(|(name, (needed, cap))| {
                batches
                    .get(name.as_str())
                    .is_some_and(|n| *n > cap - needed)
            }) {
                // Keep the memory order even when a service is at its limit.
                break;
            }
            for (name, (needed, _)) in &claim.limited {
                *batches.entry(name).or_default() += needed;
            }
            live.extend(&claim.shared);
            private += claim.private;
            if live.len() + private > self.limit {
                break;
            }
            jobs.push(id.clone());
        }
        jobs
    }

    pub fn begin(&mut self, id: &JobId) -> Result<(), String> {
        if !self.ready().contains(id) {
            return Err("resource grant cannot admit this job".into());
        }
        self.active.insert(id.clone());
        self.live.extend(self.pending[id].shared.iter().cloned());
        Ok(())
    }

    pub fn remove(&mut self, id: &JobId) -> Vec<String> {
        let Some(claim) = self.pending.remove(id) else {
            return Vec::new();
        };
        self.active.remove(id);
        let mut retired = Vec::new();
        for name in claim.shared {
            let left = self.left.get_mut(&name).expect("registered claim");
            *left -= 1;
            if *left == 0 && self.live.remove(&name) {
                retired.push(name);
            }
        }
        retired
    }
}

/// Match dispatch before reserving either fixed or ranged copies.
pub fn selected(loaded: &Loaded, id: &JobId, filter: Option<&crate::contract::Filter>) -> bool {
    use crate::session::parts::Selection;
    let Some(filter) = filter else { return true };
    let part = match id {
        JobId::Part { name, .. } => Selection::for_part(name, Some(filter)),
        _ => Selection::All,
    };
    let effective = match &part {
        Selection::All => filter,
        Selection::Case(f) => f,
        Selection::Excluded => return false,
    };
    !matches!(
        loaded.config.runs[id.run_name()].kind,
        fastgate_workspace::config::RunKind::Command { .. }
    ) || effective.matches(&crate::command::CommandRunner::whole(id.run_name()))
}

pub fn requests(
    loaded: &Loaded,
    jobs: impl Iterator<Item = JobId>,
    filter: Option<&crate::contract::Filter>,
) -> Vec<(JobId, Claim)> {
    jobs.filter_map(|id| {
        if !selected(loaded, &id, filter) {
            return None;
        }
        let run = &loaded.config.runs[id.run_name()];
        let names = &run.resources;
        if names.is_empty() {
            return None;
        }
        let places = run.kind.case_resources().then(|| loaded.case_limit(run));
        let mut claim = Claim::default();
        for name in names {
            let spec = &loaded.project.resource[name].value;
            if spec.release.is_some() {
                claim.warm.insert(name.clone());
            }
            if spec.share == Share::Run {
                claim.shared.insert(name.clone());
            } else if let Some(count) = places.or_else(|| spec.fixed_copies()) {
                // The queue reserves a ranged pool apart from fixed service slots.
                if spec.release.is_none() {
                    claim.private += count as usize;
                } else if let Some(max) = &spec.max_copies {
                    claim.limited.insert(name.clone(), (count, max.value.get()));
                }
            }
        }
        Some((id, claim))
    })
    .collect()
}
