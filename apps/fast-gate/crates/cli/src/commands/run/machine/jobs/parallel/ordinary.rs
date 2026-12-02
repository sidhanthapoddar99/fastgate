use super::super::{Draft, Driver, Failure, LeafOutcome, Work, cache, fault, reports};
use crate::frame::LogDirectory;
use fast_gate_config::JobId;
use fast_gate_queue::{Request, model::Registration};
use fast_gate_run::session::graph::{Graph, State};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Planned {
    pub(super) pending: BTreeMap<JobId, cache::Pending>,
    pub(super) hits: BTreeMap<JobId, reports::Packet>,
}

pub(super) fn plan(
    driver: &Driver<'_, '_>,
    graph: &mut Graph<Registration>,
    drafts: &mut BTreeMap<JobId, (Request, Draft)>,
    logs: LogDirectory,
) -> Result<Planned, Failure> {
    let mut planned = Planned::default();
    if !driver.work.result_reuse || driver.interrupt.requested() {
        return Ok(planned);
    }
    let ready: Vec<_> = graph
        .nodes()
        .filter(|id| matches!(id, JobId::Target(_)) && graph.state(id) == Some(State::Ready))
        .cloned()
        .collect();
    for id in ready {
        let (_, draft) = drafts.get_mut(&id).expect("a selected target draft");
        if draft.plan.staging.is_some() {
            continue;
        }
        match cache::plan(driver, &draft.plan.target) {
            cache::Plan::Run(pending) => {
                draft.plan.record_result = pending.traces();
                draft.plan.cache_artifacts = pending.collects_artifacts();
                planned.pending.insert(id, pending);
            }
            cache::Plan::Hit { origin, declared } => {
                draft.plan.logs = logs;
                let packet = report_hit(driver, draft, origin, declared)?;
                graph
                    .reuse_ready(&id)
                    .map_err(|_| fault("the cached target was not ready"))?;
                drafts.remove(&id);
                planned.hits.insert(id, packet);
            }
        }
    }
    Ok(planned)
}

fn report_hit(
    driver: &Driver<'_, '_>,
    draft: &Draft,
    origin: String,
    declared: bool,
) -> Result<reports::Packet, Failure> {
    let work = Work {
        run_id: draft.run.as_str(),
        ..*driver.work
    };
    match cache::hit(driver, &work, &draft.plan, origin, declared)? {
        LeafOutcome::Report(packet) => Ok(packet),
        LeafOutcome::Abort(_) => Err(fault("the cached pass has no verified report")),
    }
}
