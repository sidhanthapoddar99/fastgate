use super::super::{Draft, Driver, Failure, LeafOutcome, Work, cache, fault, reports};
use crate::frame::LogDirectory;
use fastgate_config::JobId;
use fastgate_queue::{Request, model::Registration};
use fastgate_run::session::graph::{Graph, State};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Planned {
    pub(super) pending: BTreeMap<JobId, cache::Pending>,
    pub(super) hits: BTreeMap<JobId, reports::Packet>,
}

pub(super) fn plan(
    driver: &Driver<'_, '_, '_>,
    graph: &mut Graph<Registration>,
    drafts: &mut BTreeMap<JobId, (Request, Draft)>,
    logs: LogDirectory,
) -> Result<Planned, Failure> {
    let mut planned = Planned::default();
    if !driver.work.result_reuse || driver.interrupt.requested() {
        return Ok(planned);
    }
    for target in &driver.work.picked.targets {
        let group = target_jobs(driver, target);
        if group.iter().any(|id| {
            graph.state(id) != Some(State::Ready)
                || drafts
                    .get(id)
                    .is_none_or(|(_, draft)| draft.plan.staging.is_some())
        }) {
            continue;
        }
        let group: Vec<_> = group
            .into_iter()
            .map(|id| {
                let part = drafts[&id].1.plan.part.as_deref();
                let plan = cache::plan(driver, target, part);
                (id, plan)
            })
            .collect();
        planned.keep_group(driver, graph, drafts, logs, group)?;
    }
    Ok(planned)
}

fn target_jobs(driver: &Driver<'_, '_, '_>, target: &str) -> Vec<JobId> {
    match driver.parts(target) {
        Some(parts) => parts
            .iter()
            .map(|name| JobId::Part {
                parent: target.into(),
                name: name.clone(),
            })
            .collect(),
        None => vec![JobId::Target(target.into())],
    }
}

impl Planned {
    fn keep_group(
        &mut self,
        driver: &Driver<'_, '_, '_>,
        graph: &mut Graph<Registration>,
        drafts: &mut BTreeMap<JobId, (Request, Draft)>,
        logs: LogDirectory,
        group: Vec<(JobId, cache::Plan)>,
    ) -> Result<(), Failure> {
        let all_hit = group
            .iter()
            .all(|(_, plan)| matches!(plan, cache::Plan::Hit(_)));
        for (id, plan) in group {
            let (_, draft) = drafts.get_mut(&id).expect("a selected target draft");
            let pending = match plan {
                cache::Plan::Run(pending) => pending,
                cache::Plan::Hit(hit) if all_hit => {
                    draft.plan.logs = logs;
                    let packet = report_hit(driver, draft, hit)?;
                    graph
                        .reuse_ready(&id)
                        .map_err(|_| fault("the cached target was not ready"))?;
                    drafts.remove(&id);
                    self.hits.insert(id, packet);
                    continue;
                }
                cache::Plan::Hit(hit) => hit.run_with_parts(),
            };
            draft.plan.record_result = pending.traces();
            draft.plan.record_tree = pending.records_tree();
            draft.plan.tree_sample = pending.tree_sample();
            draft.plan.files = pending.files();
            draft.plan.cache_artifacts = pending.collects_artifacts();
            self.pending.insert(id, pending);
        }
        Ok(())
    }
}

fn report_hit(
    driver: &Driver<'_, '_, '_>,
    draft: &Draft,
    hit: cache::Hit,
) -> Result<reports::Packet, Failure> {
    let work = Work {
        run_id: draft.run.as_str(),
        ..*driver.work
    };
    match cache::hit(driver, &work, &draft.plan, hit)? {
        LeafOutcome::Report(packet) => Ok(packet),
        LeafOutcome::Abort(_) => Err(fault("the cached pass has no verified report")),
    }
}
