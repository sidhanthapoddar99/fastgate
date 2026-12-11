//! What the queue's ledger says about checkouts and projects, for callers outside admission.

use super::Store;
use std::path::{Path, PathBuf};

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

    /// Whether `project` has no lease and no waiting or stalled ticket in the queue whose kept
    /// history is at `kept`. A dead coordinator can leave a guarded worker on its lease, so a
    /// caller checks this before it retires a folder whose creator has exited. No queue at all
    /// is idle; a queue that cannot be read, or holds a damaged entry, is busy.
    pub fn project_idle(kept: &Path, project: &str) -> bool {
        idle(Self::existing(kept), project)
    }
}

fn idle(store: fastgate_diag::Result<Option<Store>>, project: &str) -> bool {
    let Ok(store) = store else {
        return false;
    };
    let Some(store) = store else { return true };
    store.scan().is_ok_and(|scan| {
        scan.damaged.is_empty()
            && !scan
                .leases
                .iter()
                .any(|lease| lease.lease.ticket.who.project == project)
            && !scan
                .tickets
                .iter()
                .chain(&scan.stalled)
                .any(|ticket| ticket.who.project == project)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_base::RunId;
    use fastgate_diag::{Diagnostic, codes::queue as code};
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

    #[test]
    fn a_project_is_idle_only_when_the_ledger_proves_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(&dir.path().join("queue")).unwrap();
        assert!(idle(Ok(None), "p"), "no queue holds no lease");
        assert!(idle(Ok(Some(store.clone())), "p"), "an empty queue");
        let unreadable = Diagnostic::error(&code::QUEUE_IO, "fixture").into();
        assert!(!idle(Err(unreadable), "p"), "an unreadable queue is busy");

        let admission = store.admission().unwrap();
        let held = store
            .write_lease(&admission, &lease("leased", "p", "/w"))
            .unwrap();
        admission.release().unwrap();
        assert!(!idle(Ok(Some(store.clone())), "p"), "its own lease");
        assert!(
            idle(Ok(Some(store.clone())), "q"),
            "another project's lease"
        );
        held.release().unwrap();

        let admission = store.admission().unwrap();
        let _ticket = store
            .write_ticket(&admission, &ticket("waiting", "q", "/w"))
            .unwrap();
        admission.release().unwrap();
        assert!(!idle(Ok(Some(store)), "q"), "its own waiting ticket");
    }
}
