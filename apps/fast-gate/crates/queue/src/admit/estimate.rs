//! An ask drawn from what a target's recent runs measured. A measured peak can pass the most a run
//! could ever be granted here, and a refusal would lock the target out for good, because no new run
//! could replace the measurement. Such an estimate is lowered to that most, with a warning, so the
//! run waits until it can run alone.

use super::{Queue, Request};
use crate::machine;
use crate::schedule;
use fast_gate_diag::{Diagnostic, codes::queue as code};

impl Queue {
    /// Lowers `req`'s memory ask, an estimate, to the most it could be granted here: its budget, its
    /// project's share, and every cgroup above this process. Returns the warning when it lowered it.
    pub fn fit_estimate(&self, req: &mut Request) -> fast_gate_diag::Result<Option<Diagnostic>> {
        if self.parent.is_some() {
            // A measured child request that exceeds its ancestor is a permanent refusal.
            return Ok(None);
        }
        let machine = self.machine()?;
        let budget = self.limits.budget(&machine)?;
        let (_, budget_max) = schedule::most(
            &budget,
            &machine,
            req.class,
            req.cap.strictest(req.checkout_cap),
        );
        let mut hard_max = u64::MAX;
        let mut room = budget_max;
        let mut tightest = None;
        let slice = self.choose_slice(&req.run)?;
        for dir in self.bounds(slice.as_ref())? {
            if let Some(m) = machine::cgroup::memory(&dir)? {
                hard_max = hard_max.min(m.max);
                if m.room() < room {
                    room = m.room();
                    tightest = Some(dir);
                }
            }
        }
        let max = budget_max.min(hard_max);
        let occupies_part_of_limit = req.ask.memory == hard_max && room < req.ask.memory;
        if req.ask.memory <= max && !occupies_part_of_limit {
            return Ok(None);
        }
        let most = max.min(room);
        if most == 0 {
            return Err(Box::new(Diagnostic::error(
                &code::WOULD_WAIT,
                format!(
                    "run {} has no room for a memory grant in its current bounds",
                    req.run
                ),
            )));
        }
        let mut warning = Diagnostic::warning(
            &code::ESTIMATE_ABOVE,
            format!(
                "run {}: its target's recent runs need about {}, and the most it could be granted \
                 here is {}; it asks for that, and waits to run alone",
                req.run,
                crate::bytes(req.ask.memory),
                crate::bytes(most)
            ),
        );
        if let Some(credit) = tightest
            .as_deref()
            .and_then(machine::cgroup::cache_estimate)
            .filter(|credit| *credit > 0)
        {
            warning = warning.note(format!("the cgroup may reclaim about {} of file cache. Its current charges determine admission", crate::bytes(credit)));
        }
        req.ask.memory = most;
        req.ask.alone = true;
        Ok(Some(warning))
    }
}

#[cfg(test)]
mod tests {
    use super::super::Probe;
    use super::*;
    use crate::machine::Machine;
    use crate::model::{Ask, Cap, Class, Limits, Priority, RunId};
    use crate::{Store, Wait};

    const GIB: u64 = 1 << 30;

    fn fixture(dir: &std::path::Path, ask: u64) -> (Queue, Request) {
        let store = Store::at(&dir.join("queue")).expect("store");
        let limits = Limits::from_config(&Default::default()).expect("defaults");
        let mut q = Queue::new(store, limits);
        q.probe = Probe::Fixed(Machine::fixed(4, 16 * GIB, 16 * GIB));
        let bound = dir.join("cgroup");
        std::fs::create_dir(&bound).expect("bound");
        std::fs::write(bound.join("memory.max"), (4 * GIB).to_string()).expect("limit");
        std::fs::write(bound.join("memory.current"), GIB.to_string()).expect("usage");
        std::fs::write(bound.join("memory.stat"), "inactive_file 0").expect("stats");
        q.cgroups.push(bound);
        let req = Request {
            run: RunId::new("big").expect("id"),
            project: "p".into(),
            worktree: dir.to_path_buf(),
            target: "t".into(),
            class: Class::Suite,
            priority: Priority::Normal,
            ask: Ask {
                threads_min: 1,
                threads_max: 1,
                memory: ask,
                temp: None,
                slots: Default::default(),
                locks: Default::default(),
                alone: false,
            },
            cap: Cap::default(),
            checkout_cap: Cap::default(),
        };
        (q, req)
    }

    #[test]
    fn an_estimate_above_the_budget_is_lowered_and_the_run_starts_alone() {
        let dir = tempfile::tempdir().expect("temp");
        let (q, mut req) = fixture(dir.path(), 64 * GIB);
        let refused = q.admit(req.clone(), Wait::No, &mut |_| {});
        let refused = refused.expect_err("above the budget");
        assert_eq!(refused.code.id, code::NEVER_FITS.id);
        let warning = q.fit_estimate(&mut req).expect("reads").expect("lowered");
        assert_eq!(warning.code.id, code::ESTIMATE_ABOVE.id);
        assert_eq!(req.ask.memory, 3 * GIB, "the caller already uses one GiB");
        let lease = q
            .admit(req.clone(), Wait::No, &mut |_| {})
            .expect("starts alone");
        assert_eq!(lease.memory(), req.ask.memory);
        assert!(
            q.fit_estimate(&mut req).expect("reads").is_none(),
            "already fits"
        );
    }

    #[test]
    fn a_waiters_own_usage_leaves_less_room_than_its_exact_hard_limit() {
        let dir = tempfile::tempdir().expect("temp");
        let (q, mut req) = fixture(dir.path(), 4 * GIB);
        let warning = q.fit_estimate(&mut req).expect("reads").expect("lowered");
        assert_eq!(warning.code.id, code::ESTIMATE_ABOVE.id);
        assert_eq!(req.ask.memory, 3 * GIB);
        assert!(req.ask.alone);
        q.admit(req, Wait::No, &mut |_| {}).expect("attainable");
    }
}
