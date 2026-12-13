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
    use fastgate_base::RunId;
    use fastgate_schedule::model::{Ask, Cap, Class, FORMAT, Grant, Lease, Priority, Ticket, Who};

    fn ticket(run: &str, project: &str, worktree: &str) -> Ticket {
        Ticket {
            format: FORMAT,
            run: RunId::new(run).unwrap(),
            who: Who {
                project: project.into(),
                worktree: PathBuf::from(worktree),
                target: "t".into(),
                class: Class::Suite,
                priority: Priority::Normal,
                pid: std::process::id(),
                pid_start: 1,
                boot_id: None,
            },
            ask: Ask::resources(1, 1 << 20),
            cap: Cap::default(),
            checkout_cap: Cap::default(),
            bounds: Vec::new(),
            disk: None,
            asked_at_ms: fastgate_base::time::now_ms(),
            seq: 0,
            ledger_root: None,
            registered_tick: None,
            expected_ms: None,
            memory_estimate: None,
            policy: None,
            parent: None,
            needs: Vec::new(),
        }
    }

    fn lease(run: &str, project: &str, worktree: &str) -> Lease {
        Lease {
            ticket: ticket(run, project, worktree),
            grant: Grant {
                threads: 1,
                memory: 1 << 20,
                at_ms: 0,
                order: None,
            },
            kept: None,
        }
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
