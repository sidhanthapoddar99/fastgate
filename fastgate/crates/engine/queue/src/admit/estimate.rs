//! Fit a default hard cap to the limits in force at registration. Live occupancy
//! belongs to admission and can only delay granting that cap.

use super::{Queue, Request};
use crate::machine;
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_schedule::model::Class;

/// A finite ancestor also holds the gate's coordinator and resident peers. Leave an eighth
/// of its configured cap free for those processes, up to 256 MiB. Admission checks current
/// use separately and can still wait if those processes use more.
pub(super) fn ancestor_job_budget(max: u64) -> u64 {
    max.saturating_sub(max.div_ceil(8).min(256 << 20))
}

impl Queue {
    /// The request's stable ceiling, including the reserved margin under finite ancestors.
    pub fn stable_capacity(&self, req: &Request) -> fastgate_diag::Result<(u32, u64)> {
        let (threads, memory, _) = self.capacity_bound(req, &self.limits)?;
        Ok((threads, memory))
    }

    /// The most threads that the run of `lease` may ever get here: what it asked for, within the
    /// budget and the caps of its project and checkout.
    pub fn maximum_threads(&self, lease: &crate::Lease) -> fastgate_diag::Result<u32> {
        let (record, machine) = (lease.record(), self.machine()?);
        let ticket = &record.ticket;
        let budget = match self.store.current_limits()? {
            Some(limits) if ticket.policy.shared.is_none() && ticket.parent.is_none() => {
                crate::probe::Named::read()
                    .limits(limits)
                    .budget(&machine)?
            }
            _ => ticket.policy.budget(&machine).strictest(&record.kept),
        };
        let cap = ticket.cap.strictest(ticket.checkout_cap);
        let (threads, _) = fastgate_schedule::schedule::most(&budget, &machine, cap);
        Ok(threads.min(ticket.ask.threads_max))
    }

    /// A live grant can grow only as far as its original record permits.
    /// Keep the immutable ceilings here. The room at each offer still enforces
    /// the user's current reserve before any increase reaches the kernel.
    pub fn growth_memory(&self, req: &Request) -> fastgate_diag::Result<u64> {
        let mut limits = self.limits;
        if self.store.reserve_path().is_some()
            && self.machine_limits.is_none()
            && self.parent.is_none()
        {
            limits.reserve_memory = Some(fastgate_base::amount::Amount::Count(0));
        }
        Ok(self.capacity_bound(req, &limits)?.1)
    }

    fn capacity_bound(
        &self,
        req: &Request,
        limits: &fastgate_schedule::Limits,
    ) -> fastgate_diag::Result<(u32, u64, Option<std::path::PathBuf>)> {
        let machine = self.machine()?;
        let (threads, mut maximum) = req.stable_budget(limits, &machine)?;
        let mut threads = threads.min(self.probe.own_threads(&machine)?);
        let slice = self.choose_slice(&req.run)?;
        let mut tightest = None;
        for dir in self.bounds(slice.as_ref())? {
            if let Some(max) = machine::cgroup::memory_max(&dir)?
                && ancestor_job_budget(max) < maximum
            {
                maximum = ancestor_job_budget(max);
                tightest = Some(dir);
            }
        }
        if let Some(parent) = &self.parent {
            threads = threads.min(parent.grant.threads);
            maximum = maximum.min(parent.grant.memory);
        }
        Ok((threads, maximum, tightest))
    }

    /// Fit the default cap to machine and project policy and the enclosing cgroups' limits.
    /// The queue still waits for room under those limits before granting it.
    pub fn fit_default_memory(
        &self,
        req: &mut Request,
    ) -> fastgate_diag::Result<Option<Diagnostic>> {
        let suite_waits_alone = req.class == Class::Suite;
        self.fit_memory(req, suite_waits_alone)
    }

    /// Fit the default cap and retain the request's sharing policy.
    pub fn fit_shared_default_memory(
        &self,
        req: &mut Request,
    ) -> fastgate_diag::Result<Option<Diagnostic>> {
        self.fit_memory(req, false)
    }

    fn fit_memory(
        &self,
        req: &mut Request,
        wait_alone: bool,
    ) -> fastgate_diag::Result<Option<Diagnostic>> {
        if self.parent.is_some() {
            // A delegated request must fit the authority of its enclosing grant.
            return Ok(None);
        }
        let (_, maximum, tightest) = self.capacity_bound(req, &self.limits)?;
        if maximum == 0 {
            return Err(Box::new(Diagnostic::error(
                &code::COMMAND_NOT_RUN,
                format!(
                    "run {} needs {} but can never get a positive memory cap under its machine \
                     budget, own limit, and enclosing cgroup limits",
                    req.run,
                    fastgate_base::format::bytes(req.ask.memory)
                ),
            )));
        }
        if req.ask.memory <= maximum {
            return Ok(None);
        }
        let alone = req.ask.alone || wait_alone;
        let admission = if alone {
            "waits to run alone"
        } else {
            "may run beside other work"
        };
        let mut warning = Diagnostic::warning(
            &code::ESTIMATE_ABOVE,
            format!(
                "run {}: its default memory cap is {}, and its limits allow at most {}; \
                 it asks for that and {admission}",
                req.run,
                fastgate_base::format::bytes(req.ask.memory),
                fastgate_base::format::bytes(maximum)
            ),
        );
        if let Some(credit) = tightest
            .as_deref()
            .and_then(machine::cgroup::cache_estimate)
            && credit > 0
        {
            warning = warning.note(format!(
                "the cgroup has about {} of clean inactive file cache available for admission",
                fastgate_base::format::bytes(credit)
            ));
        }
        req.ask.memory = maximum;
        req.ask.alone = alone;
        Ok(Some(warning))
    }
}

#[cfg(test)]
mod tests {
    use super::super::Probe;
    use super::*;
    use crate::Store;
    use fastgate_base::RunId;
    use fastgate_schedule::Wait;
    use fastgate_schedule::model::Limits;
    use fastgate_schedule::model::Machine;

    const GIB: u64 = 1 << 30;

    fn fixture(dir: &std::path::Path, ask: u64) -> (Queue, Request) {
        let store = Store::at(&dir.join("queue")).expect("store");
        let limits = Limits::test_defaults();
        let mut q = Queue::new(store, limits);
        q.scopes = false;
        q.probe = Probe::Fixed(Machine::fixed(4, 16 * GIB, 16 * GIB));
        let bound = dir.join("cgroup");
        std::fs::create_dir(&bound).expect("bound");
        std::fs::write(bound.join("memory.max"), (4 * GIB).to_string()).expect("limit");
        std::fs::write(bound.join("memory.current"), GIB.to_string()).expect("usage");
        std::fs::write(bound.join("memory.stat"), "inactive_file 0").expect("stats");
        q.cgroups = vec![bound];
        let req = crate::ticket::fixture(RunId::new("big").expect("id"), dir, "p", "t", 1, ask);
        (q, req)
    }

    #[test]
    fn stable_capacity_cannot_exceed_the_delegated_grant() {
        use super::super::child::Parent;
        use fastgate_schedule::model::{Grant, Registration};

        let dir = tempfile::tempdir().expect("temp");
        let (mut queue, request) = fixture(dir.path(), GIB);
        let (threads, memory) = queue.stable_capacity(&request).unwrap();
        assert!(threads > 1 && memory > GIB);
        queue.parent = Some(Parent {
            registration: Registration {
                run: RunId::new("parent").unwrap(),
                seq: 1,
                ledger_root: None,
            },
            grant: Grant {
                start: None,
                reserve: None,
                threads: 1,
                memory: GIB,
                at_ms: 0,
                order: None,
            },
            dir: dir.path().to_path_buf(),
        });
        assert_eq!(queue.stable_capacity(&request).unwrap(), (1, GIB));
    }

    #[test]
    fn the_host_reserve_is_charged_once_for_a_whole_budget_job() {
        use fastgate_base::amount::Amount;

        let dir = tempfile::tempdir().expect("temp");
        let (mut queue, mut request) = fixture(dir.path(), 27 * GIB);
        queue.cgroups.clear();
        queue.limits.reserve_memory = Some(Amount::Count(6 * GIB));
        queue.probe = Probe::Fixed(Machine::fixed(8, 32 * GIB, 30 * GIB));
        let error = queue
            .admit(request.clone(), Wait::No, &mut |_| panic!("cannot fit"))
            .expect_err("an explicit ask must fit the hard budget");
        assert_eq!(error.code.id, code::NEVER_FITS.id);
        assert!(error.cause.contains("27.0 GiB") && error.cause.contains("26.0 GiB"));

        request.class = Class::Suite;
        queue
            .fit_default_memory(&mut request)
            .expect("size default");
        assert!(request.ask.alone);
        let lease = queue
            .admit(request, Wait::No, &mut |_| {})
            .expect("the OS uses 2 GiB of the reserve and the live floor still fits");
        assert_eq!(lease.memory(), 26 * GIB);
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
        assert_eq!(req.ask.memory, 4 * GIB - (256 << 20));
        assert!(req.ask.alone);
        assert!(q.fit_default_memory(&mut req).expect("reads").is_none());
    }

    #[test]
    fn fitting_edit_memory_preserves_the_requested_admission() {
        let dir = tempfile::tempdir().expect("temp");
        let (queue, mut request) = fixture(dir.path(), 64 * GIB);
        request.class = Class::Edit;
        for alone in [false, true] {
            let mut request = request.clone();
            request.ask.alone = alone;
            let warning = queue.fit_default_memory(&mut request).unwrap().unwrap();
            assert_eq!(request.ask.memory, 4 * GIB - (256 << 20));
            assert_eq!(request.ask.alone, alone, "{warning}");
            assert_eq!(warning.cause.contains("waits to run alone"), alone);
        }
    }

    #[test]
    fn a_zero_static_limit_cannot_grant_a_cap() {
        let dir = tempfile::tempdir().expect("temp");
        let (q, mut req) = fixture(dir.path(), 4 * GIB);
        std::fs::write(q.cgroups[0].join("memory.max"), "0").expect("limit");
        let d = q.fit_default_memory(&mut req).expect_err("no legal cap");
        assert_eq!(d.exit_code(), 3);
        assert!(
            d.cause.contains("can never get a positive memory cap") && d.cause.contains("4.0 GiB"),
            "{}",
            d.cause
        );
    }

    // Built on cgroup files; a host with no cgroup tree reads none of them.
    #[cfg(all(test, target_os = "linux"))]
    mod cgroup_shortage {
        use super::*;

        #[test]
        fn a_brief_shortage_delays_admission_without_shrinking_the_hard_cap() {
            use fastgate_schedule::schedule::{Reason, Verdict};
            use std::time::{Duration, Instant};

            let dir = tempfile::tempdir().expect("temp");
            let (q, mut req) = fixture(dir.path(), 4 * GIB);
            let current = q.cgroups[0].join("memory.current");
            let static_max = 3 * GIB;
            let cap = static_max - (256 << 20);
            std::fs::write(q.cgroups[0].join("memory.max"), static_max.to_string()).unwrap();
            std::fs::write(&current, (static_max - (128 << 20)).to_string()).unwrap();

            q.fit_default_memory(&mut req).expect("read static bounds");
            let mut waited = false;
            let lease = q
                .admit(
                    req,
                    Wait::Until(Instant::now() + Duration::from_secs(5)),
                    &mut |v| {
                        assert!(
                            matches!(v, Verdict::Waits { reason: Reason::Cgroup {
                        need, room, ..
                    }, .. } if *need == cap && *room == 128 << 20),
                            "{v:?}"
                        );
                        waited = true;
                        std::fs::write(&current, (128_u64 << 20).to_string())
                            .expect("leave the resident process");
                    },
                )
                .expect("the cap fits after freeing the temporary occupancy");
            assert!(waited, "128 MiB of room cannot authorize a start");
            assert_eq!(lease.memory(), cap);
        }
    }
    // Built on cgroup files; a host with no cgroup tree reads none of them.
    #[cfg(all(test, target_os = "linux"))]
    mod cgroup_resident {
        use super::*;

        #[test]
        fn resident_memory_exceeding_the_static_margin_expires_with_the_last_room() {
            use std::time::{Duration, Instant};

            let dir = tempfile::tempdir().expect("temp");
            let (q, mut req) = fixture(dir.path(), 4 * GIB);
            let bound = &q.cgroups[0];
            std::fs::write(bound.join("memory.max"), (3 * GIB).to_string()).unwrap();
            std::fs::write(bound.join("memory.current"), (512_u64 << 20).to_string()).unwrap();
            q.fit_default_memory(&mut req).expect("fit stable cap");
            let id = req.run.clone();
            let mut waited = false;
            let deadline = Instant::now() + Duration::from_secs(1);
            let error = q
                .admit(req, Wait::Until(deadline), &mut |_| waited = true)
                .expect_err("resident charge never drains");
            assert!(waited, "the request was eligible to wait");
            assert_eq!(error.exit_code(), 3, "{error}");
            for detail in ["2.8 GiB", "2.5 GiB", "admission deadline expired"] {
                assert!(error.cause.contains(detail), "{}", error.cause);
            }
            assert!(
                error.cause.contains(&bound.display().to_string()),
                "{}",
                error.cause
            );
            assert!(q.store.state(&id).expect("queue state").is_none());
        }
    }
}
