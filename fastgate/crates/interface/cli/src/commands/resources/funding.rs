//! Reserve memory for the services of checks that still need to run.
use super::fault;
use crate::frame::spec::Failure;
use fastgate_diag::Result;
use fastgate_queue::{Lease, Queue};
use fastgate_run::session::resource_order::{Claim, Order, requests, selected};
use fastgate_schedule::Request;
use fastgate_workspace::config::{JobId, Loaded, RunKind};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
mod shared;
pub(super) use shared::Sharing;

pub(super) fn repository(root: &Path) -> Option<(PathBuf, String)> {
    let repo = fastgate_workspace::git::Repo::open(root).ok()?;
    Some((repo.common_dir().ok()?, repo.prefix))
}

/// This name only reserves capacity. A live handoff must independently
/// confirm the inputs, identity, owner and health of the prepared service.
pub(super) fn service_id(
    store: &fastgate_queue::Store,
    project: &str,
    scope: (&Path, &str),
    name: &str,
    bytes: u64,
) -> std::result::Result<String, String> {
    let data = serde_json::to_vec(&("service/1", store.kept(), project, scope, name, bytes))
        .map_err(|_| "cannot identify service reservation")?;
    Ok(fastgate_base::hex::encode(Sha256::digest(data)))
}

/// The largest size that every charge of the run's own `claims` is a multiple of. A grant is
/// rounded down to it, because what is left over holds no further service.
fn step(claims: &[(JobId, Claim)]) -> u64 {
    fn common(a: u64, b: u64) -> u64 {
        if b == 0 { a } else { common(b, a % b) }
    }
    let sizes = claims
        .iter()
        .flat_map(|(_, claim)| claim.shared.values().chain(claim.warm.values()));
    sizes.copied().fold(0, common).max(1)
}

/// What a run waits a while for when earlier runs show that its runner needs `runner`, beside
/// `services`. 0 when nothing shows it, or when `ceiling` leaves too little room to wait for it.
fn known_least(runner: u64, services: u64, ceiling: u64) -> u64 {
    // Where services share the run's own cap, the cap that stopped a run counted them already.
    let services = if fastgate_exec::isolation::host::COPIES_SHARE_GRANT {
        0
    } else {
        services
    };
    let least = runner.saturating_add(services);
    if runner > 0 && fastgate_queue::worth_waiting(least, ceiling) {
        least
    } else {
        0
    }
}

/// What the runner of `jobs` needs to be of use: one test process of the largest kind, and for a
/// Rust target one compiler job, which holds a test process too. 0 where neither has a known size.
fn useful(loaded: &Loaded, jobs: &[JobId]) -> u64 {
    let least = |id: &JobId| {
        let run = &loaded.config.runs[id.run_name()];
        let job = match run.kind {
            RunKind::Rust(_) => fastgate_lang_rust::jobs::JOB_BYTES,
            _ => 0,
        };
        crate::languages::case_bytes(run).max(job)
    };
    jobs.iter().map(least).max().unwrap_or(0)
}

#[derive(Default)]
pub(in crate::commands) struct Budget {
    pub(in crate::commands) bytes: u64,
    /// The order, and the size that every charge in it is a multiple of.
    order: Option<(Order, u64)>,
    /// What the runner needs to be of use. The run waits until that is free beside its services, and
    /// the services leave it when they can run one after another.
    useful: u64,
    /// The charge of each kept service.
    kept: BTreeMap<String, u64>,
    ordinary: BTreeMap<String, u64>,
}

/// Only positive evidence counts. A report can omit targets answered before admission.
pub(in crate::commands) fn fresh_targets(
    doc: &serde_json::Value,
) -> impl Iterator<Item = String> + '_ {
    crate::runview::rows(doc, "targets")
        .filter(|target| matches!(target["status"].as_str(), Some("passed" | "failed")))
        .filter(|target| crate::commands::run::used_all(target))
        .filter_map(|target| target["name"].as_str().map(str::to_owned))
}

/// Each service has its own set of consumers, including indirect dependencies.
/// A fresh aggregate covers its parts, even if they weren't selected by name.
pub(in crate::commands) fn whole_services<'a>(
    loaded: &'a Loaded,
    fresh: &BTreeSet<String>,
) -> BTreeSet<&'a str> {
    let mut covered = BTreeMap::new();
    for (name, run) in &loaded.config.runs {
        if run.resources.is_empty() {
            continue;
        }
        let ran = loaded.config.model.run_as(name).any(|n| fresh.contains(n));
        for key in loaded
            .project
            .service_closure(run.resources.iter().map(String::as_str))
        {
            *covered.entry(loaded.shown(key)).or_insert(true) &= ran;
        }
    }
    covered
        .into_iter()
        .filter_map(|(name, ran)| ran.then_some(name))
        .collect()
}

/// Adds what the services of `names` take to the run's `request`.
pub(in crate::commands) fn require_room(
    loaded: &Loaded,
    names: &[String],
    filter: Option<&fastgate_run::contract::Filter>,
    request: &mut Request,
    queue: &Queue,
    history: Option<&fastgate_queue::history::WorkloadHistory>,
) -> std::result::Result<(), Failure> {
    Budget::selected(loaded, names, filter)?.require(loaded, request, queue)?;
    if request.ask.service_bytes > 0
        && let Some(growth) = &mut request.ask.grow
        && let Some(history) = history
    {
        history.service_width(growth);
    }
    Ok(())
}

/// Keeps the part of `lease` that the services of `names` take apart from the runner's.
pub(in crate::commands) fn reserve(
    loaded: &Loaded,
    names: &[String],
    filter: Option<&fastgate_run::contract::Filter>,
    lease: &mut Lease,
) -> std::result::Result<(), Failure> {
    let services = Budget::selected(loaded, names, filter)?.fit(lease.memory())?;
    Ok(lease.reserve_copies(services)?)
}

impl Budget {
    pub(in crate::commands) fn selected(
        loaded: &Loaded,
        names: &[String],
        filter: Option<&fastgate_run::contract::Filter>,
    ) -> Result<Self> {
        if loaded.project.resource.is_empty() {
            return Ok(Self::default());
        }
        let jobs = names.iter().flat_map(|name| {
            loaded
                .config
                .graph
                .leaves(name)
                .into_iter()
                .flatten()
                .map(|leaf| leaf.id.clone())
        });
        let jobs: Vec<_> = jobs.filter(|id| selected(loaded, id, filter)).collect();
        let useful = useful(loaded, &jobs);
        let claims = requests(loaded, jobs.into_iter(), filter);
        super::portable::check(loaded, claims.iter().map(|(id, _)| id))?;
        if claims
            .iter()
            .all(|(_, claim)| claim.shared.is_empty() && claim.warm.is_empty())
        {
            return Ok(Self {
                useful,
                ..Self::default()
            });
        }
        let kept = claims
            .iter()
            .flat_map(|(_, claim)| claim.warm.clone())
            .collect();
        let ordinary = claims
            .iter()
            .flat_map(|(_, claim)| claim.shared.iter())
            .filter(|(_, bytes)| **bytes > 0)
            .map(|(name, bytes)| (loaded.shown(name).to_owned(), *bytes))
            .collect();
        let step = step(&claims);
        let order = Order::plan(claims, false).map_err(|why| fault(why).boxed())?;
        Ok(Self {
            bytes: order.parallel,
            order: Some((order, step)),
            useful,
            kept,
            ordinary,
        })
    }

    fn minimum(&self) -> u64 {
        self.order
            .as_ref()
            .map_or(self.bytes, |(order, step)| order.minimum(*step))
    }

    /// The part of `grant` for the services, beside a runner that gets at least the smallest cold
    /// one the queue accepts. They run side by side only while that leaves the runner enough to be
    /// of use. A runner that gets less starts nothing, while services that run one after another
    /// only take longer.
    pub(in crate::commands) fn fit(&self, grant: u64) -> Result<u64> {
        if let Some((order, step)) = &self.order {
            let least = fastgate_queue::MIN_COLD_MEMORY;
            let beside = |runner: u64| {
                let room = grant.saturating_sub(runner);
                room - room % step
            };
            let mut available = beside(least.max(self.useful));
            if order.check(available).is_err() {
                available = beside(least);
                order.check(available).map_err(|why| fault(why).boxed())?;
                if self.useful > least {
                    available = order.minimum(*step);
                }
            }
            Ok(self.bytes.min(available))
        } else {
            Ok(self.bytes)
        }
    }

    pub(in crate::commands) fn runner(&self, grant: u64) -> Result<u64> {
        grant
            .checked_sub(self.fit(grant)?)
            .filter(|n| *n > 0)
            .ok_or_else(|| fault("container resources leave no room for the runner").boxed())
    }

    pub(in crate::commands) fn require(
        &self,
        loaded: &Loaded,
        request: &mut Request,
        queue: &Queue,
    ) -> std::result::Result<(), Failure> {
        if !self.kept.is_empty() {
            let (dir, prefix) =
                repository(&loaded.root).unwrap_or_else(|| (loaded.root.clone(), String::new()));
            let scope = (dir.as_path(), prefix.as_str());
            for (name, bytes) in &self.kept {
                let limit = loaded.resource_memory(name);
                let id = match Sharing::of(loaded, name) {
                    Some(sharing) => {
                        let sharing = sharing.map_err(fault)?;
                        sharing.reserve(&queue.store, &request.project, scope, limit)
                    }
                    None => service_id(&queue.store, &request.project, scope, name, limit),
                };
                let id = id.map_err(fault)?;
                request.ask.services.insert(
                    id.clone(),
                    fastgate_schedule::model::Service {
                        fixed: loaded.container_memory().is_some(),
                        name: loaded.shown(name).to_owned(),
                        limit,
                    },
                );
                if request.ask.shared_memory.insert(id, *bytes).is_some() {
                    return Err(fault("duplicate prepared service").into());
                }
            }
        }
        if self.bytes == 0 {
            return Ok(());
        }
        let (_, ceiling) = queue.stable_capacity(request)?;
        let runner = self.runner(ceiling)?;
        for (name, &limit) in &self.ordinary {
            request.ask.services.insert(
                name.clone(),
                fastgate_schedule::model::Service {
                    fixed: loaded.container_memory().is_some(),
                    name: name.clone(),
                    limit,
                },
            );
        }
        request.ask.service_bytes = ceiling - runner;
        request.ask.add_memory(self.bytes, ceiling);
        if let Some(growth) = &mut request.ask.grow {
            // What its threads bring is the runner's, so all that the services take comes on top.
            growth.base = growth.base.saturating_add(self.bytes);
            // An ask with a kept service gets no less than it asks for.
            if self.kept.is_empty() {
                growth.min_memory = self.least(ceiling).min(request.ask.memory);
                growth.known = known_least(growth.known, self.bytes, ceiling);
            }
        }
        Ok(())
    }

    pub(in crate::commands) fn has_kept(&self) -> bool {
        !self.kept.is_empty()
    }

    /// Whether `lease` and `ordinary` already reserve every service this budget needs.
    pub(in crate::commands) fn covered_by(
        &self,
        loaded: &Loaded,
        project: &fastgate_store::ProjectId,
        lease: &Lease,
        ordinary: u64,
    ) -> std::result::Result<bool, Failure> {
        if self.bytes == 0 && self.kept.is_empty() {
            return Ok(true);
        }
        if self.bytes > 0 {
            if !fastgate_exec::isolation::host::COPIES_SHARE_GRANT && lease.external_memory() == 0 {
                return Ok(false);
            }
            if ordinary < self.minimum() {
                return Ok(false);
            }
        }
        if self.kept.is_empty() {
            return Ok(true);
        }
        self.kept_covered(loaded, project, lease)
    }

    fn kept_covered(
        &self,
        loaded: &Loaded,
        project: &fastgate_store::ProjectId,
        lease: &Lease,
    ) -> std::result::Result<bool, Failure> {
        let ask = &lease.record().ticket.ask;
        let (dir, prefix) =
            repository(&loaded.root).unwrap_or_else(|| (loaded.root.clone(), String::new()));
        let scope = (dir.as_path(), prefix.as_str());
        for (name, bytes) in &self.kept {
            let limit = loaded.resource_memory(name);
            let reserved = match Sharing::of(loaded, name) {
                Some(sharing) => sharing
                    .map_err(fault)?
                    .reservation(lease, project.as_str(), scope, limit)
                    .map_err(fault)?
                    .map(|(_, size)| size),
                None => {
                    let id = service_id(lease.store(), project.as_str(), scope, name, limit)
                        .map_err(fault)?;
                    ask.shared_memory.get(&id).copied()
                }
            };
            if reserved.is_none_or(|b| b < *bytes) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The least the run can do anything with. The queue may start an ask it sized itself on less
    /// than the ask, but no container shrinks with it.
    fn least(&self, ceiling: u64) -> u64 {
        let beside = |runner: u64| self.minimum().saturating_add(runner);
        let useful = Some(beside(self.useful)).filter(|least| *least < ceiling);
        beside(fastgate_queue::MIN_COLD_MEMORY).max(useful.unwrap_or(0))
    }
}

#[cfg(test)]
mod tests;

/// Read the hard limit after a kill and the reservation from recent use in a single lookup.
pub(in crate::commands) fn load_service_memory(loaded: &mut Loaded) {
    if loaded.project.resource.is_empty() {
        return;
    }
    let Some((home, project)) = crate::runview::kept_home(loaded, None) else {
        return;
    };
    let memory = std::cell::OnceCell::new();
    let machine = || *memory.get_or_init(|| fastgate_queue::machine_memory().ok());
    let kept = home.path(fastgate_store::Area::Queue);
    let mut seen = std::collections::BTreeSet::new();
    for key in loaded.project.resource.keys() {
        let shown = loaded.shown(key);
        if !seen.insert(shown.to_owned()) {
            continue;
        }
        if let Ok((limit, reservation)) =
            fastgate_queue::history::service_budget_in(&kept, project.as_str(), shown, machine)
        {
            let shown = shown.to_owned();
            if let Some(bytes) = limit {
                loaded.service_memory.insert(shown.clone(), bytes);
            }
            if let Some(bytes) = reservation {
                loaded.service_reservations.insert(shown, bytes);
            }
        }
    }
}

/// Whether `lease` already covers every service that `targets` need.
pub(in crate::commands) fn covers_targets(
    loaded: &Loaded,
    home: &fastgate_store::Home,
    project: &fastgate_store::ProjectId,
    targets: &[String],
    lease: &Lease,
) -> std::result::Result<bool, Failure> {
    if loaded.project.resource.is_empty() || targets.is_empty() {
        return Ok(true);
    }
    let budget = Budget::selected(loaded, targets, None)?;
    if budget.bytes == 0 && !budget.has_kept() {
        return Ok(true);
    }
    let grant = super::Grant::new(loaded, home, project, Some(lease));
    budget.covered_by(
        loaded,
        project,
        lease,
        fastgate_run::session::ResourceGrant::memory(&grant),
    )
}
