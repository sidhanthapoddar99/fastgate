//! Register remaining jobs under the coordinator's lease before starting any service.
use super::{Driver, Failure, Graph, JobId, RunId, TargetJob, code, fault};
use crate::commands::resources::Grant;
use crate::frame::events::seen::Seen;
use fastgate_exec::process::room::Told;
use fastgate_link::events::{
    Endpoint,
    request::{Listener, Reply},
};
use fastgate_run::session::{
    ResourceFault, ResourceGrant, RunServices, SharedRequest, graph::State,
};
use std::sync::Arc;

/// A shared service that could not start, or could not be given back, as the run reports it.
pub(super) fn service_fault(why: ResourceFault) -> Failure {
    why.error(&code::COMMAND_NOT_RUN, str::to_owned).into()
}

impl Driver<'_, '_> {
    pub(super) fn service_grant(&self) -> Grant<'_> {
        let db = self.ctx.run_worker.as_ref().and_then(|p| p.databases());
        Grant::new(
            self.work.loaded,
            self.home,
            self.work.project,
            Some((self.lease, db)),
        )
    }

    pub(super) fn services(&self, graph: &Graph<RunId>) -> Result<RunServices, Failure> {
        let jobs = graph
            .nodes()
            .filter(|id| graph.state(id) == Some(State::Ready))
            .cloned();
        let grant = self.service_grant();
        RunServices::new(
            self.work.loaded,
            jobs,
            grant.memory(),
            false,
            self.work.filter,
            grant.case_copies(),
        )
        .map_err(fault)
    }

    pub(super) fn demand(
        &self,
        services: &mut RunServices,
        id: &JobId,
    ) -> Result<(Option<Endpoint>, Option<Demand>), Failure> {
        let Some(request) = services.claim(self.work.loaded, id).map_err(fault)? else {
            return Ok((None, None));
        };
        let (listener, endpoint) = Listener::new().map_err(super::output_fault)?;
        Ok((Some(endpoint), Some(Demand { listener, request })))
    }

    /// Starts what `job` asks for. The job's worker only waits, so the run tells what the start
    /// itself waits for.
    pub(super) fn serve(&self, job: &TargetJob, request: SharedRequest, reply: Reply) {
        let tell = |told: Told<'_>| {
            if let Some(seen) = Seen::told(told, job.target.clone(), job.part.clone()) {
                self.publish(Some(&job.run), seen);
            }
        };
        let tickets = super::super::super::worker_unit(self.lease)
            .map_err(|_| ResourceFault::from("cannot supervise shared service"))
            .and_then(|parent| {
                let grant = self.service_grant().telling(Some(Arc::new(tell)));
                request.acquire(self.work.loaded, parent.as_ref(), &grant)
            });
        if let Ok(bytes) = serde_json::to_vec(&tickets) {
            // The requester can have timed out or been cancelled while waiting.
            let _ = reply.send(&bytes);
        }
    }
}

pub(super) struct Demand {
    pub(super) listener: Listener,
    pub(super) request: SharedRequest,
}
