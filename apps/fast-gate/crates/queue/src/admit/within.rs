//! A run inside another run's lease. It takes no second share of threads and memory: one process
//! tree with two shares could wait on itself. It may use no more than the enclosing run holds. The
//! named slots and locks the enclosing run does not hold, such as a database server's connections,
//! are claimed for it in the queue: a lease of no threads and no memory, which lives while the
//! claiming process holds it or the enclosing run's slice holds a process, so it is released with
//! the run.

use super::{Queue, Request, Wait};
use crate::lease::Lease;
use crate::model::{Ask, Cap, LockMode, RunId, Slot};
use crate::schedule::Verdict;
use crate::store::{LaunchRecord, Stage};
use fast_gate_diag::{Diagnostic, codes::queue as code};

impl Queue {
    pub(super) fn within(
        &self,
        mut outer: Lease,
        req: Request,
        wait: Wait,
        waiting: &mut dyn FnMut(&Verdict),
    ) -> fast_gate_diag::Result<Lease> {
        if req.ask.threads_min > outer.threads() || req.ask.memory > outer.memory() {
            return Err(asks_more(&req, &outer, "threads or memory"));
        }
        let held = outer.held_asks();
        let claim = uncovered(&held, &req.ask, outer.threads())
            .map_err(|lock| asks_more(&req, &outer, &format!("the lock `{lock}` exclusively")))?;
        if claim.slots.is_empty() && claim.locks.is_empty() {
            return Ok(outer);
        }
        let (record, file) = self.claim(&outer, req.target, claim, wait, waiting)?;
        outer.add_claim(record, file);
        Ok(outer)
    }
}

impl Queue {
    /// Takes `claim` as a lease of its own for the run `outer`, whose launch record follows the
    /// enclosing run's slice, so the claim lives as long as the run.
    fn claim(
        &self,
        outer: &Lease,
        target: String,
        claim: Ask,
        wait: Wait,
        waiting: &mut dyn FnMut(&Verdict),
    ) -> fast_gate_diag::Result<(crate::model::Lease, crate::store::LeaseFile)> {
        let who = &outer.record().ticket.who;
        let request = Request {
            run: RunId::generate(),
            project: who.project.clone(),
            worktree: who.worktree.clone(),
            target,
            class: who.class,
            priority: who.priority,
            ask: claim,
            cap: Cap::default(),
        };
        let lease = self.take(request, wait, waiting)?;
        let (record, file) = lease.into_parts().ok_or_else(|| {
            Box::new(Diagnostic::error(
                &fast_gate_diag::codes::cli::INTERNAL,
                "a claim's lease came back without its file",
            ))
        })?;
        let mut launch = LaunchRecord::admitted();
        launch.stage = Stage::Running;
        if let Some(enclosing) = self.store.launch_record(outer.run())? {
            launch.slice = enclosing.slice;
            launch.slice_dir = enclosing.slice_dir;
            launch.group = enclosing.group;
        }
        let a = self.store.admission()?;
        self.store.write_launch(&a, record.run(), &launch)?;
        Ok((record, file))
    }
}

/// The slots and locks `inner` asks for that the enclosing run's `held` asks, its own and the
/// claims made for it, do not hold, as a claim of fixed counts for the enclosing run's `threads`:
/// only what is missing, because what it holds is already counted against the pool. A lock held
/// shared that is asked for exclusively is an error, named: the claim would wait on the enclosing
/// run itself.
fn uncovered(held: &[&Ask], inner: &Ask, threads: u32) -> Result<Ask, String> {
    let mut claim = Ask {
        threads_min: 0,
        threads_max: 0,
        memory: 0,
        slots: Default::default(),
        locks: Default::default(),
        alone: false,
    };
    for (name, slot) in &inner.slots {
        let need = slot.taken(threads);
        let have: u32 = held
            .iter()
            .filter_map(|a| a.slots.get(name))
            .map(|s| s.taken(threads))
            .sum();
        if need > have {
            let fixed = Slot {
                count: need - have,
                capacity: slot.capacity,
                per_thread: false,
            };
            claim.slots.insert(name.clone(), fixed);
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
            (Some(LockMode::Shared), LockMode::Exclusive) => return Err(name.clone()),
            (None, m) => {
                claim.locks.insert(name.clone(), *m);
            }
        }
    }
    Ok(claim)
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
        assert_eq!(uncovered(&[&outer], &inner, 4), Err("schema".into()));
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
