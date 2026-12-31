//! A retained service owns no CPU and exactly its own memory. Admit a
//! separate helper before recovery starts an independent capture.
use super::{
    LaunchRecord, Lease, Liveness, Presence, Registration, Result, Store, liveness, unknown,
};
use fastgate_schedule::{Ask, Class, Request};

impl Store {
    /// Keep the durable grant for receipt verification. Only a matching, ended registration
    /// with no remaining processes can return its runner share to the current plan.
    pub(crate) fn service_remainder(
        &self,
        lease: &fastgate_schedule::model::Lease,
        record: &LaunchRecord,
    ) -> Option<u64> {
        let bytes = record.external_memory?.get();
        (record.registered == Some(lease.ticket.seq)
            && !record.external_services.is_empty()
            && (record.stage == crate::store::Stage::Ended
                || (record.stage == crate::store::Stage::Running
                    && (matches!(record.on_this_boot(), Ok(false))
                        || liveness(&self.lease_path(lease.run())) == Liveness::Dead)))
            && lease.ticket.parent.is_none()
            && bytes >= lease.ticket.ask.external_minimum()
            && bytes < lease.grant.memory
            && self.launch_presence(record) == Presence::Absent)
            .then_some(bytes)
    }
}

impl crate::Queue {
    pub fn admit_service_cleanup<'a>(
        &self,
        owner: &Registration,
        memory: u64,
        handle: String,
        area: &std::path::Path,
        parent: impl Into<Option<&'a std::path::Path>>,
    ) -> Result<Lease> {
        let service = self
            .store
            .read_lease(&self.store.lease_path(&owner.run))?
            .filter(|l| l.ticket.registration() == *owner)
            .ok_or_else(|| unknown(&owner.run, "prepared service registration changed"))?;
        if !service.kept_service() {
            let record = self.store.service_launch(owner)?;
            if record.external_services.is_empty()
                || record.external_memory.is_none()
                || self.store.launch_presence(&record) != super::Presence::Absent
            {
                return Err(unknown(&owner.run, "cleanup requires an abandoned service"));
            }
            // A collector now owns the lease lock. Persist the verified end before
            // asking for helper room, so the lock cannot revive the runner charge.
            if record.stage == crate::store::Stage::Running {
                self.store.update_services(owner, false, |_| Ok(()))?;
            }
        }
        let who = service.ticket.who;
        let request = Request {
            run: fastgate_base::RunId::generate(),
            project: who.project,
            worktree: who.worktree,
            target: "release prepared service".into(),
            class: Class::Edit,
            // Its end gives back more than it takes, so it waits for no thread of a busy machine.
            ask: Ask {
                threads_min: 0,
                ..Ask::resources(1, memory)
            },
            cap: service.ticket.cap,
            checkout_cap: service.ticket.checkout_cap,
            expected_ms: None,
            pace: None,
            builds: None,
        };
        let lease = self.grant_cleanup(request, area, parent.into())?;
        // Only publish the marker after the locked lease itself has
        // been flushed. An interrupted unmarked grant is reclaimable.
        self.store
            .update_services(&lease.registration(), true, |record| {
                if !record.before_launch()
                    || !record.external_services.is_empty()
                    || handle.is_empty()
                {
                    return Err(unknown(lease.run(), "cleanup grant changed"));
                }
                record.external_services.insert(handle.clone());
                Ok(())
            })?;
        Ok(lease)
    }
}
