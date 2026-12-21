//! Register remaining jobs under the coordinator's lease before starting any service.
use super::{Driver, Failure, Graph, JobId, RunId, fault};
use crate::commands::resources::Grant;
use fastgate_run::session::{RunServices, SharedTicket, graph::State};
use std::collections::BTreeMap;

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
        RunServices::new(self.work.loaded, jobs, self.service_grant().slots(), false).map_err(fault)
    }

    pub(super) fn acquire(
        &self,
        services: &mut RunServices,
        id: &JobId,
    ) -> Result<BTreeMap<String, SharedTicket>, Failure> {
        if !services.includes(id) {
            return Ok(Default::default());
        }
        let parent = super::super::super::worker_unit(self.lease)?;
        services
            .acquire(self.work.loaded, parent.as_ref(), &self.service_grant(), id)
            .map_err(fault)
    }
}
