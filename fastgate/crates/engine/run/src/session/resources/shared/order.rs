//! A run reserves service slots only for a complete order. A started
//! service stays charged through its last remaining consumer.
use fastgate_workspace::config::{JobId, Loaded, keys::resource::Share};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Default)]
pub struct Claim {
    pub shared: BTreeSet<String>,
    pub private: usize,
}

pub struct Order {
    pub jobs: Vec<JobId>,
    pub slots: usize,
    pub parallel: usize,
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

    pub fn check(&self, limit: usize) -> Result<(), String> {
        self.fit(limit).map(drop)
    }

    fn fit(&self, limit: usize) -> Result<Option<Vec<JobId>>, String> {
        if self.slots <= limit {
            return Ok(None);
        }
        // Only search when the ordinary schedule exceeds this grant.
        // Trying each distinct first claim covers groups with several ends.
        let jobs = &self.alternatives;
        if !jobs.is_empty()
            && jobs
                .iter()
                .all(|(_, c)| c.shared.len() + c.private <= limit)
        {
            let mut tried = BTreeSet::new();
            let left = clients(jobs);
            for (i, (_, c)) in jobs.iter().enumerate() {
                if tried.insert((&c.shared, c.private)) {
                    let mut pending = jobs.clone();
                    pending.swap(0, i);
                    let candidate = Self::witness(pending, left.clone(), self.parallel, false);
                    if candidate.slots <= limit {
                        return Ok(Some(candidate.jobs));
                    }
                }
            }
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
    limit: usize,
}

impl Claims {
    pub fn new(jobs: Requests, limit: usize, fixed: bool) -> Result<Self, String> {
        let order = Order::plan(jobs.clone(), fixed)?;
        let order = order.fit(limit)?.unwrap_or(order.jobs);
        Ok(Self {
            order,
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
        let mut live = self.live.clone();
        let mut private: usize = self.active.iter().map(|id| self.pending[id].private).sum();
        let mut jobs = Vec::new();
        for id in &self.order {
            let Some(claim) = self.pending.get(id) else {
                continue;
            };
            if self.active.contains(id) {
                continue;
            }
            live.extend(claim.shared.iter().cloned());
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

pub fn requests(
    loaded: &Loaded,
    jobs: impl Iterator<Item = JobId>,
    filter: Option<&crate::contract::Filter>,
) -> Vec<(JobId, Claim)> {
    jobs.filter_map(|id| {
        use crate::session::parts::Selection;
        let run = &loaded.config.runs[id.run_name()];
        if let Some(filter) = filter
            && matches!(
                run.kind,
                fastgate_workspace::config::RunKind::Command { .. }
            )
        {
            let part = match &id {
                JobId::Part { name, .. } => Selection::for_part(name, Some(filter)),
                _ => Selection::All,
            };
            let effective = match &part {
                Selection::All => filter,
                Selection::Case(f) => f,
                Selection::Excluded => return None,
            };
            if !effective.matches(&crate::command::CommandRunner::whole(id.run_name())) {
                return None;
            }
        }
        let names = &run.resources;
        if names.is_empty() {
            return None;
        }
        let mut claim = Claim::default();
        for name in names {
            if loaded.project.resource[name].value.share == Share::Run {
                claim.shared.insert(name.clone());
            } else {
                claim.private += 1;
            }
        }
        Some((id, claim))
    })
    .collect()
}
