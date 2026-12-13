//! What the queue's ledger says about checkouts, for callers outside admission.

use super::Store;
use std::path::PathBuf;

impl Store {
    /// The worktree of every live lease, then of every waiting ticket.
    pub fn checkout_roots(&self) -> fastgate_diag::Result<impl Iterator<Item = PathBuf>> {
        let scan = self.scan()?;
        Ok(scan
            .leases
            .into_iter()
            .map(|live| live.lease.ticket.who.worktree)
            .chain(scan.tickets.into_iter().map(|ticket| ticket.who.worktree)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_schedule::model::{Lease, Ticket};

    fn ticket(run: &str, project: &str, worktree: &str) -> Ticket {
        let mut ticket = Ticket::fixture(run, 1, 1 << 20);
        ticket.who.project = project.into();
        ticket.who.worktree = PathBuf::from(worktree);
        ticket.who.pid = std::process::id();
        ticket.asked_at_ms = fastgate_base::time::now_ms();
        ticket
    }

    fn lease(run: &str, project: &str, worktree: &str) -> Lease {
        Lease::fixture(ticket(run, project, worktree), 1)
    }

    #[test]
    fn checkout_roots_name_every_lease_then_every_waiting_ticket() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(&dir.path().join("queue")).unwrap();
        let admission = store.admission().unwrap();
        let _lease = store
            .write_lease(&admission, &lease("leased", "p", "/leased"))
            .unwrap();
        let _ticket = store
            .write_ticket(&admission, &ticket("waiting", "p", "/waiting"))
            .unwrap();
        admission.release().unwrap();

        let roots: Vec<_> = store.checkout_roots().unwrap().collect();

        assert_eq!(
            roots,
            [PathBuf::from("/leased"), PathBuf::from("/waiting")],
            "a lease's worktree comes before a ticket's"
        );
    }
}
