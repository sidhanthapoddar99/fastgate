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
        let machine = self.machine()?;
        let budget = self.limits.budget(&machine)?;
        let (_, mut most) = schedule::most(&budget, &machine, req.class, req.cap);
        for dir in self.bounds()? {
            if let Some(m) = machine::cgroup::memory(&dir)? {
                most = most.min(m.max);
            }
        }
        if req.ask.memory <= most {
            return Ok(None);
        }
        let warning = Diagnostic::warning(
            &code::ESTIMATE_ABOVE,
            format!(
                "run {}: its target's recent runs need about {}, and the most it could be granted \
                 here is {}; it asks for that, and waits to run alone",
                req.run,
                crate::bytes(req.ask.memory),
                crate::bytes(most)
            ),
        );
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

    #[test]
    fn an_estimate_above_the_budget_is_lowered_and_the_run_starts_alone() {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(&dir.path().join("queue")).expect("store");
        let limits = Limits::from_config(&Default::default()).expect("defaults");
        let mut q = Queue::new(store, limits);
        q.probe = Probe::Fixed(Machine::fixed(4, 16 * GIB, 16 * GIB));
        let mut req = Request {
            run: RunId::new("big").expect("id"),
            project: "p".into(),
            worktree: dir.path().to_path_buf(),
            target: "t".into(),
            class: Class::Suite,
            priority: Priority::Normal,
            ask: Ask {
                threads_min: 1,
                threads_max: 1,
                memory: 64 * GIB,
                slots: Default::default(),
                locks: Default::default(),
                alone: false,
            },
            cap: Cap::default(),
        };
        let refused = q.admit(req.clone(), Wait::No, &mut |_| {});
        let refused = refused.expect_err("above the budget");
        assert_eq!(refused.code.id, code::NEVER_FITS.id);
        let warning = q.fit_estimate(&mut req).expect("reads").expect("lowered");
        assert_eq!(warning.code.id, code::ESTIMATE_ABOVE.id);
        assert!(req.ask.memory < 16 * GIB, "{}", req.ask.memory);
        let lease = q
            .admit(req.clone(), Wait::No, &mut |_| {})
            .expect("starts alone");
        assert_eq!(lease.memory(), req.ask.memory);
        assert!(
            q.fit_estimate(&mut req).expect("reads").is_none(),
            "already fits"
        );
    }
}
