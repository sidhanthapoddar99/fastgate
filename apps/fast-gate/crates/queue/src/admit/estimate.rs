//! Fit a default hard cap to the limits in force at registration. Live occupancy
//! belongs to admission and can only delay granting that cap.

use super::{Queue, Request};
use crate::machine;
use crate::schedule;
use fast_gate_diag::{Diagnostic, codes::queue as code};

impl Queue {
    /// Fit the default cap to machine and project policy and the enclosing cgroups' limits.
    /// The queue still waits for room under those limits before granting it.
    pub fn fit_default_memory(
        &self,
        req: &mut Request,
    ) -> fast_gate_diag::Result<Option<Diagnostic>> {
        let machine = self.machine()?;
        let budget = self.limits.budget(&machine)?;
        let (_, mut maximum) = schedule::most(
            &budget,
            &machine,
            req.class,
            req.cap.strictest(req.checkout_cap),
        );
        let slice = self.choose_slice(&req.run)?;
        for dir in self.bounds(slice.as_ref())? {
            if let Some(max) = machine::cgroup::memory_max(&dir)? {
                maximum = maximum.min(max);
            }
        }
        if maximum == 0 {
            return Err(Box::new(Diagnostic::error(
                &code::COMMAND_NOT_RUN,
                format!(
                    "run {} can never get a positive memory cap under its machine budget, share, \
                     and enclosing cgroup limits",
                    req.run
                ),
            )));
        }
        if req.ask.memory <= maximum {
            return Ok(None);
        }
        let warning = Diagnostic::warning(
            &code::ESTIMATE_ABOVE,
            format!(
                "run {}: its default memory cap is {}, and its limits allow at most {}; \
                 it asks for that and waits to run alone",
                req.run,
                crate::bytes(req.ask.memory),
                crate::bytes(maximum)
            ),
        );
        req.ask.memory = maximum;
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
    fn a_default_above_the_budget_is_lowered_to_the_static_limit() {
        let dir = tempfile::tempdir().expect("temp");
        let (q, mut req) = fixture(dir.path(), 64 * GIB);
        let refused = q.admit(req.clone(), Wait::No, &mut |_| {});
        assert_eq!(
            refused.expect_err("above budget").code.id,
            code::NEVER_FITS.id
        );
        let warning = q
            .fit_default_memory(&mut req)
            .expect("reads")
            .expect("lowered");
        assert_eq!(warning.code.id, code::ESTIMATE_ABOVE.id);
        assert_eq!(req.ask.memory, 4 * GIB);
        assert!(req.ask.alone);
        assert!(q.fit_default_memory(&mut req).expect("reads").is_none());
    }

    #[test]
    fn a_zero_static_limit_cannot_grant_a_cap() {
        let dir = tempfile::tempdir().expect("temp");
        let (q, mut req) = fixture(dir.path(), 4 * GIB);
        std::fs::write(q.cgroups[0].join("memory.max"), "0").expect("limit");
        let d = q.fit_default_memory(&mut req).expect_err("no legal cap");
        assert_eq!(d.exit_code(), 3);
        assert!(
            d.cause.contains("can never get a positive memory cap"),
            "{}",
            d.cause
        );
    }

    #[test]
    fn a_brief_shortage_delays_admission_without_shrinking_the_hard_cap() {
        use crate::schedule::{Reason, Verdict};
        use std::time::{Duration, Instant};

        let dir = tempfile::tempdir().expect("temp");
        let (q, mut req) = fixture(dir.path(), 4 * GIB);
        let current = q.cgroups[0].join("memory.current");
        let static_cap = 3 * GIB;
        std::fs::write(q.cgroups[0].join("memory.max"), static_cap.to_string()).unwrap();
        std::fs::write(&current, (static_cap - (128 << 20)).to_string()).unwrap();

        q.fit_default_memory(&mut req).expect("read static bounds");
        let mut waited = false;
        let lease = q
            .admit(
                req,
                Wait::Until(Instant::now() + Duration::from_secs(5)),
                &mut |v| {
                    assert!(
                        matches!(v, Verdict::Waits { reason: Reason::Cgroup {
                    need, room
                }, .. } if *need == static_cap && *room == 128 << 20),
                        "{v:?}"
                    );
                    waited = true;
                    std::fs::write(&current, "0").expect("release the temporary occupancy");
                },
            )
            .expect("the cap fits after freeing the temporary occupancy");
        assert!(waited, "128 MiB of room cannot authorize a start");
        assert_eq!(lease.memory(), static_cap);
    }
}
