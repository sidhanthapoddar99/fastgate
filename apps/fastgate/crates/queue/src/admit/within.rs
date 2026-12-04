//! A run inside another run's lease. It takes no second share of threads and memory: one process
//! tree with two shares could wait on itself. It may use no more than the enclosing run holds. The
//! named slots and locks the enclosing run does not hold, such as a database server's connections,
//! are claimed for it in the queue: a lease of no threads and no memory, which lives while the
//! claiming process holds it or the enclosing run's slice holds a process, so it is released with
//! the run.

use super::{Queue, Request, Wait, WaitFor};
use crate::disk::Policy;
use crate::lease::Lease;
use crate::model::{self, Ask, Cap, LockMode, Registration, RunId, Slot, Ticket};
use crate::schedule::Verdict;
use crate::store::Scan;
use fastgate_diag::{Diagnostic, codes::queue as code};
use std::path::Path;

impl Queue {
    /// Check and retain new destinations before an inherited runner can start producers.
    pub fn retain_outputs(&self, outer: Lease, worktree: &Path) -> fastgate_diag::Result<Lease> {
        let requested = self.disk_policy(worktree)?;
        if !needs_outputs(&outer, requested.as_ref()) {
            return Ok(outer);
        }
        let who = &outer.record().ticket.who;
        let request = Request {
            run: RunId::generate(),
            project: who.project.clone(),
            worktree: worktree.to_path_buf(),
            target: "run:outputs".into(),
            class: who.class,
            priority: who.priority,
            ask: Ask {
                threads_min: 0,
                threads_max: 0,
                memory: 0,
                temp: None,
                slots: Default::default(),
                locks: Default::default(),
                alone: false,
            },
            cap: Cap::default(),
            expected_ms: None,
            memory_estimate: None,
            checkout_cap: Cap::default(),
        };
        // The enclosing command already has a grant. A changed output policy must not hold it
        // forever before the worker's bounded producer startup begins.
        self.within(outer, request, Wait::No, &mut |_| {})
    }

    pub(super) fn within(
        &self,
        mut outer: Lease,
        req: Request,
        wait: Wait,
        waiting: &mut dyn FnMut(&Verdict),
    ) -> fastgate_diag::Result<Lease> {
        if req.ask.threads_min > outer.threads() || req.ask.memory > outer.memory() {
            return Err(asks_more(&req, &outer, "threads or memory"));
        }
        outer.verify_share(&req.project, &req.worktree, req.cap, req.checkout_cap)?;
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
        let lease = self.take(
            request,
            Some(parent.clone()),
            WaitFor::Run(wait, None, &code::COMMAND_NOT_RUN),
            waiting,
        )?;
        let (_, file) = lease
            .into_parts()
            .ok_or_else(|| super::internal("a claim's lease came back without its file"))?;
        outer.set_covered_claims(self.held_claims(&parent, &parent.run, wait)?);
        outer.hold_claim(file);
        Ok(outer)
    }

    fn held_claims(
        &self,
        parent: &Registration,
        run: &RunId,
        wait: Wait,
    ) -> fastgate_diag::Result<Vec<Ask>> {
        crate::bounded_io::within(wait.deadline(), || {
            let _a =
                WaitFor::Run(wait, None, &code::COMMAND_NOT_RUN).admission(&self.store, run)?;
            let scan = self.store.scan()?;
            enclosing(&scan, parent)?;
            self.store.verify_inherited(&scan, parent)?;
            Ok(parent_claims(&scan, parent).cloned().collect())
        })
    }
}

fn needs_outputs(outer: &Lease, requested: Option<&Policy>) -> bool {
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
    /// Inheritance can use only the project and checkout scopes already charged by the queue.
    pub fn verify_share(
        &self,
        project: &str,
        checkout: &std::path::Path,
        cap: Cap,
        checkout_cap: Cap,
    ) -> fastgate_diag::Result<()> {
        let enclosing = &self.record().ticket;
        let refusal = |reason| {
            Diagnostic::error(&code::ASKS_MORE, format!("{reason} (lease {})", self.run()))
        };
        if checkout != enclosing.who.worktree {
            return Err(refusal("a run cannot inherit a share across a checkout boundary").into());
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
        if enclosing.cap.strictest(cap) != enclosing.cap
            || enclosing.checkout_cap.strictest(checkout_cap) != enclosing.checkout_cap
        {
            return Err(
                refusal("a run cannot inherit a lease that omits its configured share").into(),
            );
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
        priority: who.priority,
        ask,
        cap: Cap::default(),
        expected_ms: None,
        memory_estimate: None,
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

/// The slots and locks `inner` asks for that the enclosing run's `held` asks, its own and the
/// claims made for it, do not hold, as a claim of fixed counts for the enclosing run's `threads`:
/// only what is missing, because what it holds is already counted against the pool. A lock held
/// shared that is asked for exclusively is an error, named: the claim would wait on the enclosing
/// run itself.
pub(crate) fn uncovered(held: &[&Ask], inner: &Ask, threads: u32) -> Result<Ask, ClaimError> {
    let mut claim = Ask {
        threads_min: 0,
        threads_max: 0,
        memory: 0,
        temp: None,
        slots: Default::default(),
        locks: Default::default(),
        alone: false,
    };
    for (name, slot) in &inner.slots {
        let need = slot.taken(threads);
        let recorded = held.iter().filter_map(|a| a.slots.get(name));
        let have = recorded
            .clone()
            .map(|s| s.taken(threads))
            .fold(0, u32::saturating_add);
        let existing_cap = recorded.map(|s| s.capacity).min().unwrap_or(u32::MAX);
        let capacity = existing_cap.min(slot.capacity);
        if have.max(need) > capacity {
            return Err(ClaimError::Pool(name.clone(), have.max(need), capacity));
        }
        if need > have || capacity < existing_cap {
            claim.slots.insert(
                name.clone(),
                Slot {
                    count: need.saturating_sub(have),
                    capacity,
                    per_thread: false,
                },
            );
        }
    }
    for (name, mode) in &inner.locks {
        let mode_held = held
            .iter()
            .filter_map(|a| a.locks.get(name))
            .max_by_key(|m| match m {
                LockMode::Shared => 0,
                LockMode::Exclusive => 1,
            });
        match (mode_held, mode) {
            (Some(LockMode::Exclusive), _) | (Some(LockMode::Shared), LockMode::Shared) => {}
            (Some(LockMode::Shared), LockMode::Exclusive) => {
                return Err(ClaimError::Lock(name.clone()));
            }
            (None, m) => {
                claim.locks.insert(name.clone(), *m);
            }
        }
    }
    Ok(claim)
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ClaimError {
    Lock(String),
    Pool(String, u32, u32),
}

impl std::fmt::Display for ClaimError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Lock(name) => write!(f, "the lock `{name}` exclusively"),
            Self::Pool(name, need, capacity) => {
                write!(f, "{need} slots from `{name}` with capacity {capacity}")
            }
        }
    }
}

fn asks_more(req: &Request, outer: &Lease, what: &str) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::ASKS_MORE,
        format!(
            "run {} asks for {what} beyond run {}, which it is part of: it asks for at least {} \
             threads and {}, and that run holds {} threads and {}",
            req.run,
            outer.run(),
            req.ask.threads_min,
            crate::bytes(req.ask.memory),
            outer.threads(),
            crate::bytes(outer.memory())
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask() -> Ask {
        Ask {
            threads_min: 1,
            threads_max: 1,
            memory: 1,
            temp: None,
            slots: Default::default(),
            locks: Default::default(),
            alone: false,
        }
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
