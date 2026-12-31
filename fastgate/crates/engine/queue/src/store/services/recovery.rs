//! A retained service owns no CPU and exactly its own memory. Admit a
//! separate helper before recovery starts an independent capture.
use super::{Lease, Registration, Result, unknown};
use fastgate_schedule::{Ask, Class, Request};

impl crate::Queue {
    pub fn admit_service_cleanup(
        &self,
        owner: &Registration,
        memory: u64,
        handle: String,
        area: &std::path::Path,
        parent: &std::path::Path,
    ) -> Result<Lease> {
        let service = self
            .store
            .read_lease(&self.store.lease_path(&owner.run))?
            .filter(|l| l.ticket.registration() == *owner)
            .ok_or_else(|| unknown(&owner.run, "prepared service registration changed"))?;
        if !service.kept_service() {
            let record = self.store.registered_launch(owner)?;
            if record.external_services.is_empty()
                || record.external_memory.is_none()
                || self.store.launch_presence(&record) != super::Presence::Absent
            {
                return Err(unknown(&owner.run, "cleanup requires an abandoned service"));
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
        let lease = self.grant_cleanup(request, area, parent)?;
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
