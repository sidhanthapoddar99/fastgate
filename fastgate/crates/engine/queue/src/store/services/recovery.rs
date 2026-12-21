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
        self.grant_cleanup(request, area, handle)
    }
}
