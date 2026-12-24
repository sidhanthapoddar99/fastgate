//! A run inside another run's lease. It takes no second share of threads and memory: one process
//! tree with two shares could wait on itself. It may use no more than the enclosing run holds. The
//! named slots and locks the enclosing run does not hold, such as a database server's connections,
//! are claimed for it in the queue: a lease of no threads and no memory, which lives while the
//! claiming process holds it or the enclosing run's slice holds a process, so it is released with
//! the run.

use super::{Queue, Request, Wait, WaitFor};
use crate::lease::Lease;
use crate::store::Scan;
use fastgate_base::RunId;
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_schedule::model::DiskPolicy;
use fastgate_schedule::model::{self, Ask, Cap, Registration, Ticket};
use fastgate_schedule::schedule::Verdict;
use std::path::Path;

impl Queue {
    /// Check and retain new destinations before an inherited runner can start producers.
    pub fn retain_outputs(&self, outer: Lease, worktree: &Path) -> fastgate_diag::Result<Lease> {
        let requested = self.disk_policy(worktree)?;
        if !needs_outputs(&outer, requested.as_ref()) {
            return Ok(outer);
        }
        let request = Request {
            worktree: worktree.to_path_buf(),
            ..claim_request(&outer, "run:outputs".into(), Ask::none())
        };
        // The enclosing command already has a grant. A changed output policy must not hold it
        // forever before the worker's bounded producer startup begins.
        self.within(outer, request, Wait::No, &mut |_| {})
    }

    #[cfg(test)]
    pub(crate) fn grant_supplemental_claim(
        &self,
        outer: &Lease,
        ask: Ask,
    ) -> fastgate_diag::Result<Lease> {
        let request = claim_request(outer, "run:outputs".into(), ask);
        self.take(
            request,
            Some(outer.registration()),
            WaitFor(Wait::No, None),
            &mut |_| {},
        )
    }

    pub(super) fn within(
        &self,
        mut outer: Lease,
        req: Request,
        wait: Wait,
        waiting: &mut dyn FnMut(&Verdict),
    ) -> fastgate_diag::Result<Lease> {
        if !req.ask.shared_memory.is_empty() {
            return Err(asks_more(
                &req,
                &outer,
                "shared services require a root grant",
            ));
        }
        if req.ask.threads_min > outer.threads() || req.ask.memory > outer.runner_memory() {
            return Err(asks_more(&req, &outer, "threads or memory"));
        }
        outer.verify_limits((&req.project, &req.worktree), (req.cap, req.checkout_cap))?;
        if req.ask.alone && !outer.record().ticket.ask.alone {
            return Err(asks_more(&req, &outer, "the machine to itself"));
        }
        let parent = outer.record().ticket.registration();
        let seen = self.held_claims(&parent, &req.run, wait)?;
        let held: Vec<_> = std::iter::once(&outer.record().ticket.ask)
            .chain(&seen)
            .collect();
        let missing = uncovered(&held, &req.ask, outer.threads())
            .map_err(|e| asks_more(&req, &outer, &e.to_string()))?;
        let own_disk = self.disk_policy(&req.worktree)?;
        let needs_disk = needs_outputs(&outer, own_disk.as_ref());
        if missing.slots.is_empty() && missing.locks.is_empty() && !needs_disk {
            outer.set_covered_claims(seen);
            return Ok(outer);
        }
        // Keep the full request in its ticket. Every planner subtracts the enclosing run's
        // latest claims under the same lock that publishes a new one.
        let wanted = uncovered(&[], &req.ask, outer.threads())
            .map_err(|e| asks_more(&req, &outer, &e.to_string()))?;
        let request = claim_request(&outer, req.target, wanted);
        let lease = self.take(request, Some(parent.clone()), WaitFor(wait, None), waiting)?;
        let (_, file) = lease
            .into_parts()
            .ok_or_else(|| super::internal("a claim's lease came back without its file"))?;
        outer.set_covered_claims(self.held_claims(&parent, &parent.run, wait)?);
        outer.hold_claim(file, own_disk.filter(|_| needs_disk));
        Ok(outer)
    }

    fn held_claims(
        &self,
        parent: &Registration,
        run: &RunId,
        wait: Wait,
    ) -> fastgate_diag::Result<Vec<Ask>> {
        fastgate_base::bounded_io::within(wait.deadline(), || {
            let _a = WaitFor(wait, None).admission(&self.store, run)?;
            let scan = self.store.scan()?;
            enclosing(&scan, parent)?;
            self.store.verify_inherited(&scan, parent)?;
            Ok(parent_claims(&scan, parent).cloned().collect())
        })
    }
}

fn needs_outputs(outer: &Lease, requested: Option<&DiskPolicy>) -> bool {
    requested.is_some_and(|policy| {
        outer
            .record()
            .ticket
            .disk
            .as_ref()
            .is_none_or(|held| !held.covers(policy))
    })
}

impl Lease {
    /// A run inside this one belongs to the project and the checkout that the queue charged.
    pub fn verify_scope(
        &self,
        project: &str,
        checkout: &std::path::Path,
    ) -> fastgate_diag::Result<()> {
        let enclosing = &self.record().ticket;
        let refusal = |reason| {
            Diagnostic::error(&code::ASKS_MORE, format!("{reason} (lease {})", self.run()))
        };
        if checkout != enclosing.who.worktree {
            return Err(refusal("a run cannot use the lease of a run in another checkout").into());
        }
        if project != enclosing.who.project {
            return Err(Diagnostic::error(
                &code::NESTED_PROJECT_MISMATCH,
                format!(
                    "nested project `{project}` differs from project `{}` on enclosing lease {}. \
                     To align them, use the same project config for both runs, or match their \
                     `project.id` settings",
                    enclosing.who.project,
                    self.run()
                ),
            )
            .into());
        }
        Ok(())
    }

    /// The same for a run with limits of its own, which this one must hold too.
    pub fn verify_limits(
        &self,
        (project, checkout): (&str, &std::path::Path),
        (cap, checkout_cap): (Cap, Cap),
    ) -> fastgate_diag::Result<()> {
        self.verify_scope(project, checkout)?;
        let enclosing = &self.record().ticket;
        if enclosing.cap.strictest(cap) != enclosing.cap
            || enclosing.checkout_cap.strictest(checkout_cap) != enclosing.checkout_cap
        {
            let why = "a run cannot use a lease without the limits it asks for";
            return Err(Diagnostic::error(
                &code::ASKS_MORE,
                format!("{why} (lease {})", self.run()),
            )
            .into());
        }
        Ok(())
    }
}

fn claim_request(outer: &Lease, target: String, ask: Ask) -> Request {
    let who = &outer.record().ticket.who;
    Request {
        run: RunId::generate(),
        project: who.project.clone(),
        worktree: who.worktree.clone(),
        target,
        class: who.class,
        ask,
        cap: Cap::default(),
        expected_ms: None,
        pace: None,
        builds: None,
        checkout_cap: Cap::default(),
    }
}

fn enclosing<'a>(scan: &'a Scan, parent: &Registration) -> fastgate_diag::Result<&'a model::Lease> {
    scan.leases
        .iter()
        .map(|l| &l.lease)
        .find(|l| l.ticket.registration() == *parent)
        .ok_or_else(|| {
            Box::new(Diagnostic::error(
                &code::UNREADABLE_ENTRY,
                format!(
                    "enclosing run {} registration {} is not live",
                    parent.run, parent.seq
                ),
            ))
        })
}

fn parent_claims<'a>(scan: &'a Scan, parent: &'a Registration) -> impl Iterator<Item = &'a Ask> {
    scan.leases
        .iter()
        .filter(move |l| l.lease.ticket.supplemental_parent() == Some(parent))
        .map(|l| &l.lease.ticket.ask)
}

pub(super) fn project_claim(mut ticket: Ticket, scan: &Scan) -> fastgate_diag::Result<Ticket> {
    let Some(parent) = ticket.supplemental_parent() else {
        return Ok(ticket);
    };
    let outer = enclosing(scan, parent)?;
    let held: Vec<_> = std::iter::once(&outer.ticket.ask)
        .chain(parent_claims(scan, parent))
        .collect();
    ticket.ask = uncovered(&held, &ticket.ask, outer.grant.threads).map_err(|e| {
        Diagnostic::error(
            &code::ASKS_MORE,
            format!(
                "run {} cannot take {e} from enclosing run {}",
                ticket.run, parent.run
            ),
        )
    })?;
    Ok(ticket)
}

pub(crate) use fastgate_schedule::claim::uncovered;

fn asks_more(req: &Request, outer: &Lease, what: &str) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::ASKS_MORE,
        format!(
            "run {} asks for {what} beyond run {}, which it is part of: it asks for at least {} \
             threads and {}, and that run holds {} threads and {}",
            req.run,
            outer.run(),
            req.ask.threads_min,
            fastgate_base::format::bytes(req.ask.memory),
            outer.threads(),
            fastgate_base::format::bytes(outer.runner_memory())
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_schedule::claim::ClaimError;
    use fastgate_schedule::model::{LockMode, Slot};

    fn ask() -> Ask {
        Ask::resources(1, 1)
    }

    #[cfg(all(test, target_os = "linux"))]
    mod linux {
        use super::*;
        #[test]
        fn external_split_bytes_cannot_be_claimed_within_the_runner() {
            let dir = tempfile::tempdir().unwrap();
            let store = crate::Store::at(&dir.path().join("queue")).unwrap();
            let mut queue = Queue::new(store, model::Limits::fixture(1));
            queue.application = crate::admit::Application::Run;
            queue.probe = crate::Probe::Fixed(model::Machine::fixed(2, 8 << 30, 8 << 30));
            queue.cgroups.clear();
            let mut grant = queue
                .admit(Request::fixture("outer", 1, 2 << 30), Wait::No, &mut |_| {})
                .unwrap();
            grant.slice = Some(crate::scope::Slice::for_run(grant.run()));
            grant.reserve_external_memory(1 << 30).unwrap();
            let inner = Request::fixture("inner", 1, (1 << 30) + 1);
            assert!(inner.ask.memory <= grant.memory() && inner.ask.memory > grant.runner_memory());
            let err = queue
                .within(grant, inner, Wait::No, &mut |_| {})
                .unwrap_err();
            assert_eq!(err.code.id, code::ASKS_MORE.id);
        }
    }

    #[test]
    fn warm_allowances_cannot_disappear_when_inheriting_an_outer_lease() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::Store::at(&dir.path().join("queue")).unwrap();
        let mut queue = Queue::new(store, model::Limits::fixture(1));
        queue.probe = crate::Probe::Fixed(model::Machine::fixed(2, 8 << 30, 8 << 30));
        queue.cgroups.clear();
        let mut parent = Request::fixture("outer", 1, 4 << 30);
        parent.worktree = dir.path().into();
        let outer = queue.admit(parent, Wait::No, &mut |_| {}).unwrap();
        let mut inner = Request::fixture("inner", 1, 3 << 30);
        inner.worktree = dir.path().into();
        inner.ask.shared_memory.insert("store".into(), 1 << 30);
        let mut child = queue.clone();
        child.parent = Some(crate::admit::child::Parent {
            registration: outer.registration(),
            grant: outer.record().grant,
            dir: dir.path().into(),
        });
        let refusal = child
            .admit(inner.clone(), Wait::No, &mut |_| {})
            .unwrap_err();
        assert!(
            refusal.cause.contains("require a root grant"),
            "{refusal:?}"
        );
        let err = queue
            .within(outer, inner, Wait::No, &mut |_| {})
            .unwrap_err();
        assert_eq!(err.code.id, code::ASKS_MORE.id, "{err:?}");
        assert!(err.cause.contains("require a root grant"), "{err:?}");
    }

    #[test]
    fn only_what_the_enclosing_run_lacks_is_claimed() {
        let mut outer = ask();
        outer.locks.insert("schema".into(), LockMode::Shared);
        let outer = outer.connections("pg-a", 2, 50).expect("pool");
        let mut inner = ask().connections("pg-a", 1, 50).expect("pool");
        inner = inner.connections("pg-b", 3, 50).expect("pool");
        inner.locks.insert("schema".into(), LockMode::Shared);
        inner.locks.insert("cache".into(), LockMode::Exclusive);
        let claim = uncovered(&[&outer], &inner, 4).expect("a claim");
        let names: Vec<&str> = claim.slots.keys().map(String::as_str).collect();
        assert_eq!(names, ["db:pg-b"], "pg-a is covered: 4 of 8");
        assert_eq!(
            claim.slots["db:pg-b"].count, 12,
            "3 per thread, for the run's 4 threads"
        );
        assert!(!claim.slots["db:pg-b"].per_thread);
        assert_eq!(claim.locks.keys().collect::<Vec<_>>(), ["cache"]);
        inner.locks.insert("schema".into(), LockMode::Exclusive);
        assert_eq!(
            uncovered(&[&outer], &inner, 4),
            Err(ClaimError::Lock("schema".into()))
        );
    }

    #[test]
    fn a_partly_covered_pool_claims_only_what_is_missing() {
        // The run holds 2 of a pool of 4, and the inner run needs all 4: it claims the other 2,
        // never 4 more, which the pool could not hold beside the run's own 2.
        let fixed = |n| {
            let mut a = ask();
            a.slots.insert(
                "db:pg".into(),
                Slot {
                    count: n,
                    capacity: 4,
                    per_thread: false,
                },
            );
            a
        };
        let (outer, inner) = (fixed(2), fixed(4));
        let claim = uncovered(&[&outer], &inner, 1).expect("a claim");
        assert_eq!(claim.slots["db:pg"].count, 2);
        // A claim made for the run already holds 1 more: the next inner run claims 1.
        let earlier = fixed(1);
        let claim = uncovered(&[&outer, &earlier], &inner, 1).expect("a claim");
        assert_eq!(claim.slots["db:pg"].count, 1);
        let all = uncovered(&[&outer, &fixed(2)], &inner, 1).expect("covered");
        assert!(all.slots.is_empty());
    }
}
