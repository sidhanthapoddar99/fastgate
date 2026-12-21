//! A retained service owns no CPU and exactly its own memory. Admit a
//! separate helper before recovery starts an independent capture.
use super::{Lease, Registration, Result, unknown};
use fastgate_schedule::{Ask, Class, Request, Wait};

impl crate::Queue {
    pub fn admit_service_cleanup(
        &self,
        owner: &Registration,
        memory: u64,
        handle: String,
    ) -> Result<Lease> {
        let service = self
            .store
            .read_lease(&self.store.lease_path(&owner.run))?
            .filter(|l| l.kept_service() && l.ticket.registration() == *owner)
            .ok_or_else(|| unknown(&owner.run, "prepared service registration changed"))?;
        let who = service.ticket.who;
        let request = Request {
            run: fastgate_base::RunId::generate(),
            project: who.project,
            worktree: who.worktree,
            target: "release prepared service".into(),
            class: Class::Edit,
            ask: Ask::resources(1, memory),
            cap: service.ticket.cap,
            checkout_cap: service.ticket.checkout_cap,
            expected_ms: None,
            memory_estimate: None,
            pace: None,
        };
        // Never recurse into collection or wait for room while holding
        // the service lock. Leave its receipt untouched on refusal.
        let mut queue = self.clone();
        queue.reclaim_services = None;
        let lease = queue.admit(request, Wait::No, &mut |_| {})?;
        if lease.is_inherited() || lease.is_child_allocation() || lease.runner_memory() < memory {
            return Err(unknown(&owner.run, "release needs an independent grant"));
        }
        // If the collector dies, keep this grant until a successor has
        // verified the recorded helper scope is empty.
        self.store
            .update_services(&lease.registration(), true, |launch| {
                if !launch.before_launch()
                    || handle.is_empty()
                    || !launch.external_services.is_empty()
                {
                    return Err(unknown(lease.run(), "cleanup grant has changed"));
                }
                launch.external_services.insert(handle.clone());
                Ok(())
            })?;
        Ok(lease)
    }
}
