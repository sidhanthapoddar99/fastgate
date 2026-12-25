//! A run reserves service memory only for a complete order. A started
//! service stays charged through its last remaining consumer.
mod search;
use crate::contract::Filter;
use fastgate_base::format;
use fastgate_workspace::config::{
    JobId, Loaded,
    keys::{resource::Share, service::Refresh},
};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

/// Services by name, each with the bytes it is charged.
pub type Sizes = BTreeMap<String, u64>;

/// The bytes of all of `services`.
fn sum(services: &Sizes) -> u64 {
    services
        .values()
        .fold(0, |sum, bytes| sum.saturating_add(*bytes))
}

#[derive(Clone, Default)]
pub struct Claim {
    pub shared: Sizes,
    /// The bytes of all its private copies.
    pub private: u64,
    /// One fixed allocation per prepared service for the entire lease.
    pub warm: Sizes,
    /// Places required by this job and capacity of each named service.
    pub limited: BTreeMap<String, (u32, u32)>,
    /// The jobs that end before this one starts, and those that end before them.
    pub after: BTreeSet<JobId>,
}

/// More places than tests of one computer could take at a service.
const ALL: u32 = 1 << 16;

impl Claim {
    /// What one group claims of the service `name` and of those that it depends on. All groups of
    /// a run use one running service, whatever way each of them asks for it.
    fn of_service(&mut self, loaded: &Loaded, name: &str) {
        let spec = &loaded.project.resource[name].value;
        let Some(service) = &spec.service else {
            return;
        };
        for other in &service.depends_on {
            self.of_service(loaded, &other.value);
        }
        let one = loaded.one_name(name);
        let kept = spec.release.is_some();
        let bytes = loaded.resource_memory(name);
        if kept {
            self.warm.insert(one.to_owned(), bytes);
        }
        if spec.share == Share::Run {
            // A kept service is charged once for all groups already.
            let own = if kept { 0 } else { bytes };
            self.shared.insert(name.to_owned(), own);
        }
        if kept && !spec.copies_itself() {
            // One data set for all: who wants it fresh waits until nobody else uses it.
            let alone = service.refresh == Refresh::Group;
            let places = if alone { ALL } else { 1 };
            self.limited.insert(one.to_owned(), (places, ALL));
        }
    }

    fn bytes(&self) -> u64 {
        sum(&self.shared).saturating_add(self.private)
    }
}

pub struct Order {
    pub jobs: Vec<JobId>,
    /// The bytes this order needs to finish.
    pub needed: u64,
    /// The bytes every claim needs at once.
    pub parallel: u64,
    warm: Sizes,
    peak: Vec<String>,
    alternatives: Requests,
}

type Requests = Vec<(JobId, Claim)>;

fn clients(jobs: &Requests) -> BTreeMap<String, usize> {
    let mut count = BTreeMap::new();
    for (_, claim) in jobs {
        for name in claim.shared.keys() {
            *count.entry(name.clone()).or_insert(0) += 1;
        }
    }
    count
}

impl Order {
    pub fn plan(mut pending: Requests, fixed: bool) -> Result<Self, String> {
        // Reserve the kept services up front. Their copies occupy places,
        // but use only memory already paid for by the service or runner.
        let mut warm = Sizes::new();
        for (_, claim) in &mut pending {
            claim
                .shared
                .retain(|name, _| !claim.warm.contains_key(name));
            warm.append(&mut claim.warm);
        }
        let mut order = Self::ordinary(pending, fixed)?;
        let kept = sum(&warm);
        order.parallel = order.parallel.checked_add(kept).ok_or(OVERFLOW)?;
        order.needed = order.needed.checked_add(kept).ok_or(OVERFLOW)?;
        if order.peak.is_empty() {
            order.peak.extend(warm.keys().cloned());
        }
        order.warm = warm;
        Ok(order)
    }

    fn ordinary(mut pending: Requests, fixed: bool) -> Result<Self, String> {
        let left = clients(&pending);
        let shared: Sizes = pending
            .iter()
            .flat_map(|(_, claim)| claim.shared.clone())
            .collect();
        let parallel = shared
            .values()
            .chain(pending.iter().map(|(_, claim)| &claim.private))
            .try_fold(0u64, |sum, bytes| sum.checked_add(*bytes))
            .ok_or(OVERFLOW)?;
        if fixed {
            return Ok(Self::witness(pending, left, parallel, true));
        }
        let lower = largest(&pending).unwrap_or_default();
        let direct = Self::witness(pending.clone(), left.clone(), parallel, false);
        if direct.needed == lower {
            return Ok(direct);
        }
        // A client joining two services can pin both before a client
        // needing private space runs. Try an end of the group first.
        pending.sort_by_cached_key(|(_, claim)| {
            let pinned = claim.shared.keys().filter(|name| left[*name] > 1).count();
            (pinned, std::cmp::Reverse(claim.private))
        });
        let edge = Self::witness(pending.clone(), left, parallel, false);
        let mut best = if edge.needed < direct.needed {
            edge
        } else {
            direct
        };
        if best.needed > lower {
            best.alternatives = pending;
        }
        Ok(best)
    }

    fn witness(
        mut pending: Requests,
        mut left: BTreeMap<String, usize>,
        parallel: u64,
        fixed: bool,
    ) -> Self {
        let mut live = BTreeMap::<String, String>::new();
        let mut held = Sizes::new();
        let mut result = Self {
            jobs: Vec::new(),
            needed: 0,
            parallel,
            peak: Vec::new(),
            alternatives: Vec::new(),
            warm: Sizes::new(),
        };
        pending.reverse();
        while !pending.is_empty() {
            let (id, claim) = next(&mut pending, &live, fixed);
            held.extend(claim.shared.clone());
            for name in claim.shared.keys() {
                live.entry(name.clone())
                    .or_insert_with(|| id.run_name().to_owned());
            }
            let required = sum(&held).saturating_add(claim.private);
            if required > result.needed {
                result.needed = required;
                result.peak = live.values().cloned().collect();
                result.peak.push(id.run_name().to_owned());
                result.peak.sort_unstable();
                result.peak.dedup();
            }
            for name in claim.shared.keys() {
                let count = left.get_mut(name).expect("counted consumer");
                *count -= 1;
                if *count == 0 {
                    live.remove(name);
                    held.remove(name);
                }
            }
            result.jobs.push(id);
        }
        result
    }

    /// A greedy witness is an upper bound. A hard admission floor must
    /// also allow a smaller order when the bounded search can prove it.
    /// Every size here is a multiple of `step`.
    pub fn minimum(&self, step: u64) -> u64 {
        let Some(lower) = largest(&self.alternatives) else {
            return self.needed;
        };
        let (mut lo, mut hi) = (sum(&self.warm) + lower, self.needed);
        while lo < hi {
            let mid = lo + (hi - lo) / step / 2 * step;
            if self.check(mid).is_ok() {
                hi = mid;
            } else {
                lo = mid + step;
            }
        }
        hi
    }

    pub fn check(&self, limit: u64) -> Result<(), String> {
        self.fit(limit).map(drop)
    }

    fn fit(&self, limit: u64) -> Result<Option<Vec<JobId>>, String> {
        if self.needed <= limit {
            return Ok(None);
        }
        if let Some(room) = limit.checked_sub(sum(&self.warm))
            && let Some(jobs) = search::fitting(&self.alternatives, room)?
            && in_turn(&self.alternatives, &jobs)
        {
            return Ok(Some(jobs));
        }
        Err(format!(
            "the order for {} needs {} of container memory to finish, but the grant has {}",
            self.peak.join(", "),
            format::bytes(self.needed),
            format::bytes(limit)
        ))
    }
}

const OVERFLOW: &str = "container memory exceeds the supported range";

/// The most bytes one of `jobs` needs by itself.
fn largest(jobs: &Requests) -> Option<u64> {
    jobs.iter().map(|(_, claim)| claim.bytes()).max()
}

/// Whether none of `jobs` stands before one that it comes after.
fn in_turn(claims: &Requests, jobs: &[JobId]) -> bool {
    let after: BTreeMap<_, _> = claims
        .iter()
        .map(|(id, claim)| (id, &claim.after))
        .collect();
    let mut left = jobs.iter();
    std::iter::from_fn(|| left.next().map(|id| (id, left.as_slice())))
        .all(|(id, later)| later.iter().all(|other| !after[id].contains(other)))
}

/// Preserve an imposed order. Otherwise prefer clients of live services
/// and avoid opening more before their last use. A job that comes after
/// another one of them stands behind it either way.
fn next(pending: &mut Requests, live: &BTreeMap<String, String>, fixed: bool) -> (JobId, Claim) {
    let waits = |claim: &Claim| pending.iter().any(|(id, _)| claim.after.contains(id));
    let mut free = pending
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, (_, claim))| claim.after.is_empty() || !waits(claim));
    let index = match fixed || live.is_empty() {
        true => free.next(),
        false => free.min_by_key(|(_, (_, claim))| {
            let held = claim
                .shared
                .keys()
                .filter(|n| live.contains_key(*n))
                .count();
            (
                held == 0,
                claim.shared.len() - held,
                std::cmp::Reverse(held),
            )
        }),
    };
    let index = index
        .map(|(index, _)| index)
        .expect("the first of a circle-free order");
    let last = pending.len() - 1;
    pending.swap(index, last);
    pending.pop().expect("nonempty pending")
}

/// What a job that needs a service waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// The memory of the services and copies that others hold.
    Memory,
    /// A place on a kept service whose copies are all taken.
    Copies,
}

/// Register all remaining consumers before acquiring a service. A wave
/// may overlap only a prefix of the order that fits as one allocation.
pub struct Claims {
    order: Vec<JobId>,
    pending: BTreeMap<JobId, Claim>,
    active: BTreeSet<JobId>,
    left: BTreeMap<String, usize>,
    live: Sizes,
    warm: Sizes,
    limit: u64,
}

impl Claims {
    pub fn new(jobs: Requests, limit: u64, fixed: bool) -> Result<Self, String> {
        let order = Order::plan(jobs.clone(), fixed)?;
        let jobs_order = order.fit(limit)?.unwrap_or(order.jobs);
        Ok(Self {
            order: jobs_order,
            warm: order.warm,
            left: clients(&jobs),
            pending: jobs.into_iter().collect(),
            active: BTreeSet::new(),
            live: Sizes::new(),
            limit,
        })
    }

    pub fn includes(&self, id: &JobId) -> bool {
        self.pending.contains_key(id)
    }
    pub fn ready(&self) -> Vec<JobId> {
        self.admit().0
    }

    /// Why the jobs with services that may not start yet wait, when any does.
    pub fn stop(&self) -> Option<Stop> {
        self.admit().1
    }

    /// The jobs that may start, in order, and what stops the first one that may not.
    fn admit(&self) -> (Vec<JobId>, Option<Stop>) {
        let mut live = self.live.clone();
        live.extend(self.warm.clone());
        let mut private: u64 = self.active.iter().map(|id| self.pending[id].private).sum();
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
                return (jobs, Some(Stop::Copies));
            }
            for (name, (needed, _)) in &claim.limited {
                *batches.entry(name).or_default() += needed;
            }
            live.extend(claim.shared.clone());
            private = private.saturating_add(claim.private);
            if sum(&live).saturating_add(private) > self.limit {
                return (jobs, Some(Stop::Memory));
            }
            jobs.push(id.clone());
        }
        (jobs, None)
    }

    pub fn begin(&mut self, id: &JobId) -> Result<(), String> {
        if !self.ready().contains(id) {
            return Err("resource grant cannot admit this job".into());
        }
        self.active.insert(id.clone());
        self.live.extend(self.pending[id].shared.clone());
        Ok(())
    }

    pub fn remove(&mut self, id: &JobId) -> Vec<String> {
        let Some(claim) = self.pending.remove(id) else {
            return Vec::new();
        };
        self.active.remove(id);
        let mut retired = Vec::new();
        for name in claim.shared.into_keys() {
            let left = self.left.get_mut(&name).expect("registered claim");
            *left -= 1;
            if *left == 0 && self.live.remove(&name).is_some() {
                retired.push(name);
            }
        }
        retired
    }
}

/// Match dispatch before reserving either fixed or ranged copies.
pub fn selected(loaded: &Loaded, id: &JobId, filter: Option<&Filter>) -> bool {
    filter.is_none_or(|filter| filter_of(loaded, id, filter).is_some())
}

/// The filter that the job `id` runs with in a run that keeps to `filter`: a part reads a case's ID
/// without its own name before it. `None` when nothing of the job runs, because the filter takes
/// another part's case or not the one case of a command.
pub(crate) fn filter_of<'f>(
    loaded: &Loaded,
    id: &JobId,
    filter: &'f Filter,
) -> Option<Cow<'f, Filter>> {
    use crate::session::parts::Selection;
    let part = match id {
        JobId::Part { name, .. } => Selection::for_part(name, Some(filter)),
        _ => Selection::All,
    };
    let own = match part {
        Selection::All => Cow::Borrowed(filter),
        Selection::Case(own) => Cow::Owned(own),
        Selection::Excluded => return None,
    };
    let command = matches!(
        loaded.config.runs[id.run_name()].kind,
        fastgate_workspace::config::RunKind::Command { .. }
    );
    let taken = !command || own.matches(&crate::command::CommandRunner::whole(id.run_name()));
    taken.then_some(own)
}

/// What each of `jobs` claims, when `copies` cases of one target can hold services of their own.
pub fn requests(
    loaded: &Loaded,
    jobs: impl Iterator<Item = JobId>,
    filter: Option<&Filter>,
    copies: u32,
) -> Vec<(JobId, Claim)> {
    let jobs: Vec<_> = jobs.filter(|id| selected(loaded, id, filter)).collect();
    let claim = |id: &JobId| {
        let mut claim = claim(loaded, id, copies)?;
        claim.after = earlier(loaded, id, &jobs);
        Some((id.clone(), claim))
    };
    jobs.iter().filter_map(claim).collect()
}

/// Those of `jobs` that the job `id` comes after, and all that these come after, also through a job
/// that needs no service.
fn earlier(loaded: &Loaded, id: &JobId, jobs: &[JobId]) -> BTreeSet<JobId> {
    let mut all = BTreeSet::new();
    let mut left = vec![id];
    while let Some(id) = left.pop() {
        for first in loaded.config.graph.earlier(id, jobs) {
            if all.insert(first.clone()) {
                left.push(first);
            }
        }
    }
    all
}

fn claim(loaded: &Loaded, id: &JobId, copies: u32) -> Option<Claim> {
    let run = &loaded.config.runs[id.run_name()];
    let names = &run.resources;
    if names.is_empty() {
        return None;
    }
    // The places on a kept service are claimed before anyone knows `copies`.
    let cases = |copies| (run.kind.case_resources()).then(|| loaded.case_limit(run, copies));
    let (places, copies) = (cases(u32::MAX), cases(copies));
    let mut claim = Claim::default();
    for name in names {
        let spec = &loaded.project.resource[name].value;
        let bytes = loaded.resource_memory(name);
        if spec.service.is_some() {
            claim.of_service(loaded, name);
            continue;
        }
        if spec.release.is_some() {
            claim.warm.insert(name.clone(), bytes);
        }
        if spec.share == Share::Run {
            claim.shared.insert(name.clone(), bytes);
        } else if spec.release.is_none() {
            // The queue reserves a ranged pool apart from the fixed services.
            let count = copies.or_else(|| spec.fixed_copies()).unwrap_or(0);
            claim.private = bytes
                .saturating_mul(count.into())
                .saturating_add(claim.private);
        } else if let Some(max) = &spec.max_copies
            && let Some(count) = places.or_else(|| spec.fixed_copies())
        {
            claim.limited.insert(name.clone(), (count, max.value.get()));
        }
    }
    Some(claim)
}
