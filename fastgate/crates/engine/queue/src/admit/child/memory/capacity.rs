//! Recheck live child reservations before handoff or later work.

use super::super::refused;
use super::{check_request, claims_for, live};
use crate::machine::cgroup;
use crate::store::{Scan, Store};
use fastgate_diag::{Diagnostic, Result, codes::queue as code};
use fastgate_schedule::model::Registration;
use std::path::PathBuf;

#[derive(Clone, Copy)]
enum Check {
    Handoff,
    Held,
}

impl Store {
    pub(crate) fn check_child_capacity(
        &self,
        scan: &Scan,
        registration: &Registration,
    ) -> Result<()> {
        self.check_capacity(scan, registration, Check::Handoff)
    }

    pub(crate) fn check_held_child_capacity(
        &self,
        scan: &Scan,
        registration: &Registration,
    ) -> Result<()> {
        self.check_capacity(scan, registration, Check::Held)
    }

    fn check_capacity(&self, scan: &Scan, registration: &Registration, check: Check) -> Result<()> {
        let mut lease = live(scan, registration).ok_or_else(|| {
            refused(
                registration,
                "the starting registration is absent from the live inventory",
            )
        })?;
        if lease.ticket.allocation_parent().is_none() {
            return Ok(());
        }
        scan.require_complete()?;
        if matches!(check, Check::Held) {
            let launch = self.registered_launch(registration)?;
            if !matches!(
                crate::store::LaunchPhase::read(&launch),
                crate::store::LaunchPhase::Started { .. }
            ) || !launch
                .reservation
                .is_some_and(|state| state.has_exec_permission())
                || !scan
                    .charged_leases()
                    .any(|entry| entry.lease.ticket.registration() == *registration)
            {
                return Err(refused(
                    registration,
                    "the producer has no live, charged grant",
                ));
            }
        }
        let mut waiting = None;
        while let Some(parent) = lease.ticket.allocation_parent() {
            if parent.seq >= lease.ticket.seq {
                return Err(refused(parent, "the enclosing grants are out of order"));
            }
            let room = match check {
                Check::Handoff => self.child_room(scan, parent)?,
                Check::Held => self.held_room(scan, parent)?,
            };
            let claims = claims_for(scan, parent);
            if claims > room {
                let upper = match check {
                    Check::Held => room,
                    Check::Handoff => {
                        // The starter's original scope belongs to its parent.
                        let caller = lease.ticket.bounds.first().map(PathBuf::as_path);
                        self.permanent_child_limit_from(scan, parent, caller)?
                    }
                };
                check_request(parent, lease.run(), lease.grant.memory, upper)?;
                waiting.get_or_insert_with(|| Diagnostic::error(
                    &code::WOULD_WAIT,
                    format!(
                        "run {}: enclosing run {} has room for {} of its {} in live child allocations",
                        registration.run, parent.run, fastgate_base::format::bytes(room), fastgate_base::format::bytes(claims)
                    ),
                ));
            }
            lease = live(scan, parent)
                .ok_or_else(|| refused(parent, "the enclosing grant is no longer live"))?;
        }
        waiting.map_or(Ok(()), |d| Err(d.into()))
    }

    fn held_room(&self, scan: &Scan, parent: &Registration) -> Result<u64> {
        let (grant, _, pin) = self.enclosing_memory(scan, parent)?;
        // The charged reservations already cover their own memory.current.
        cgroup::child_upper_bound(pin, grant, None, None)
            .map_err(|why| refused(parent, &why.to_string()))
    }
}

// Built on cgroup files; a host with no cgroup tree reads none of them.
#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::super::tests::grant;
    use super::*;
    use crate::store::{LaunchRecord, Stage};

    #[test]
    fn a_later_producer_refuses_an_impossible_grant_without_waiting() {
        const MIB: u64 = 1 << 20;
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(&dir.path().join("queue")).unwrap();
        let group = dir.path().join("parent.slice");
        std::fs::create_dir(&group).unwrap();
        let cap = |bytes: u64| std::fs::write(group.join("memory.max"), bytes.to_string()).unwrap();
        cap(400 * MIB);
        let fastgate_base::fs::file::FileId { device, inode } =
            crate::store::identity(&group).unwrap();
        let parent = grant("parent", 1, 400 * MIB, None);
        let child = grant("child", 2, 140 * MIB, Some(&parent.ticket.registration()));
        let peer = grant("peer", 3, 140 * MIB, Some(&parent.ticket.registration()));
        let mut launch = LaunchRecord::admitted();
        launch.registered = Some(1);
        launch.stage = Stage::Running;
        launch.slice_dir = Some(group.clone());
        launch.slice_ownership = crate::scope::SliceOwnership::Owned {
            device,
            inode,
            invocation: "a".repeat(32),
        };
        let mut producer = LaunchRecord::admitted();
        producer.registered = Some(2);
        producer.stage = Stage::Running;
        producer.reservation = Some(crate::store::reservation::Reservation::Running);
        let a = store.admission().unwrap();
        let _parent = store.write_lease_with_launch(&a, &parent, &launch).unwrap();
        let _child = store
            .write_lease_with_launch(&a, &child, &producer)
            .unwrap();
        let _peer = store.write_lease(&a, &peer).unwrap();
        a.release().unwrap();

        let registration = child.ticket.registration();
        let check = || {
            let _a = store.admission().unwrap();
            store.check_held_child_capacity(&store.scan().unwrap(), &registration)
        };
        check().unwrap();
        cap(250 * MIB);
        assert_eq!(check().unwrap_err().code.id, code::WOULD_WAIT.id);
        cap(139 * MIB);
        let deadline =
            crate::launch::StartWait::deadline_after(std::time::Duration::from_secs(5)).unwrap();
        let mut attempts = 0;
        let error = crate::launch::check_start(Some(deadline), true, |_| {
            attempts += 1;
            check()
        })
        .unwrap_err();
        assert_eq!(attempts, 1, "an oversized grant must never retry");
        assert_eq!(error.code.id, code::NEVER_FITS.id);
        assert!(error.cause.contains("139.0 MiB"), "{error}");
    }
}
