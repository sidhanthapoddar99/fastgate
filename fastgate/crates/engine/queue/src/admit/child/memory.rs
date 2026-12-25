//! A parent's available child capacity keeps its own memory charge alongside every live claim.

use crate::machine::cgroup;
use crate::machine::units::Pin;
use crate::store::{LaunchRecord, Scan, Store};
use fastgate_diag::{Diagnostic, Result, codes::queue as code};
use fastgate_schedule::model::{Registration, Ticket};
use std::path::{Path, PathBuf};

mod capacity;

impl Store {
    pub(super) fn child_request_limit(&self, parent: &Registration) -> Result<u64> {
        let scan = self.scan()?;
        scan.require_complete()?;
        self.permanent_child_limit(&scan, parent)
    }

    pub(super) fn permanent_child_limit(&self, scan: &Scan, parent: &Registration) -> Result<u64> {
        self.permanent_child_limit_from(scan, parent, Some(&cgroup::own()?))
    }

    fn permanent_child_limit_from(
        &self,
        scan: &Scan,
        parent: &Registration,
        caller: Option<&Path>,
    ) -> Result<u64> {
        let (grant, launch, pin) = self.enclosing_memory(scan, parent)?;
        let dir = launch.slice_dir.as_deref().expect("pinned enclosing slice");
        let relative = caller
            .map(|path| {
                path.strip_prefix(dir).map_err(|_| {
                    super::refused(parent, "the caller is outside the enclosing cgroup")
                })
            })
            .transpose()?;
        let scope = launch.scope.filter(|name| {
            crate::scope::Slice::from_dir(dir).is_some_and(|slice| slice.scope == *name)
        });
        cgroup::child_upper_bound(
            pin,
            grant,
            relative.map(Path::to_path_buf),
            scope.map(PathBuf::from),
        )
        .map_err(|why| super::refused(parent, &why.to_string()))
    }

    fn enclosing_memory(
        &self,
        scan: &Scan,
        parent: &Registration,
    ) -> Result<(u64, LaunchRecord, Pin)> {
        let lease = live(scan, parent)
            .ok_or_else(|| super::refused(parent, "the enclosing grant is no longer live"))?;
        let launch = self.registered_launch(parent)?;
        if launch
            .reservation
            .is_some_and(|state| !state.has_exec_permission())
        {
            return Err(super::refused(
                parent,
                "the enclosing payload has no exec permission",
            ));
        }
        let dir = launch
            .slice_dir
            .as_ref()
            .ok_or_else(|| super::refused(parent, "the enclosing cgroup is missing"))?;
        let pin = launch
            .slice_ownership
            .pin(dir)
            .map_err(|why| super::refused(parent, &why))?;
        let memory = launch.runner_memory(lease)?;
        if launch.external_memory.is_some() {
            let allowed = launch.most_allowed(lease)?;
            crate::scope::verify_memory_cap(dir, allowed)
                .map_err(|why| super::refused(parent, &why))?;
        }
        Ok((memory, launch, pin))
    }

    pub(crate) fn sample_child_rooms(&self, scan: &mut Scan, tickets: &[Ticket]) {
        for parent in tickets.iter().filter_map(Ticket::allocation_parent) {
            if !scan.child_rooms.contains_key(parent) {
                let reading = self.child_room(scan, parent).map_err(|error| error.cause);
                scan.child_rooms.insert(parent.clone(), reading);
            }
        }
    }

    /// Check impossibility even when a returned claim is no longer in the aggregate.
    pub(crate) fn check_returned_limit(
        &self,
        scan: &Scan,
        lease: &fastgate_schedule::model::Lease,
    ) -> Result<()> {
        let Some(parent) = lease.ticket.allocation_parent() else {
            return Ok(());
        };
        super::claims::check(scan, &lease.ticket.ask, parent, lease.run())?;
        let caller = lease.ticket.bounds.first().map(PathBuf::as_path);
        let upper = self.permanent_child_limit_from(scan, parent, caller)?;
        check_request(parent, lease.run(), lease.grant.memory, upper)
    }

    pub(in crate::admit) fn check_child_waiter(&self, scan: &Scan, ticket: &Ticket) -> Result<()> {
        let Some(parent) = ticket.allocation_parent() else {
            return Ok(());
        };
        super::claims::check(scan, &ticket.ask, parent, &ticket.run)?;
        let room = self.permanent_child_limit(scan, parent)?;
        check_request(parent, &ticket.run, ticket.ask.memory, room)
    }

    fn child_room(&self, scan: &Scan, parent: &Registration) -> Result<u64> {
        let (grant, launch, pin) = self.enclosing_memory(scan, parent)?;
        let dir = launch.slice_dir.as_deref().expect("pinned enclosing slice");
        let children = scan
            .leases
            .iter()
            .filter_map(|entry| {
                let lease = &entry.lease;
                if lease.ticket.allocation_parent() != Some(parent) {
                    return None;
                }
                let launch = self.registered_launch(&lease.ticket.registration()).ok()?;
                let child_dir = launch.slice_dir.as_ref()?;
                let distance = child_dir.strip_prefix(dir).ok()?.components().count();
                if distance == 0 {
                    return None;
                }
                let child = launch.slice_ownership.pin(child_dir).ok()?;
                Some((child, lease.grant.memory, distance + 1))
            })
            .collect();
        cgroup::child_capacity(pin, grant, children)
            .map_err(|error| super::refused(parent, &error.to_string()))
    }
}

pub(super) fn check_request(
    parent: &Registration,
    run: &fastgate_base::RunId,
    need: u64,
    room: u64,
) -> Result<()> {
    if need > room {
        return Err(Diagnostic::error(
            &code::NEVER_FITS,
            format!(
                "run {run} needs {} from enclosing run {}, which can provide at most {}",
                fastgate_base::format::bytes(need),
                parent.run,
                fastgate_base::format::bytes(room)
            ),
        )
        .into());
    }
    Ok(())
}

pub(super) fn live<'a>(
    scan: &'a Scan,
    registration: &Registration,
) -> Option<&'a fastgate_schedule::model::Lease> {
    scan.registered(registration).map(|entry| &entry.lease)
}

fn claims_for(scan: &Scan, parent: &Registration) -> u64 {
    scan.charged_leases()
        .filter(|entry| entry.lease.ticket.allocation_parent() == Some(parent))
        .map(|entry| entry.lease.grant.memory)
        .fold(0, u64::saturating_add)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn grant(
        run: &str,
        seq: u64,
        bytes: u64,
        parent: Option<&Registration>,
    ) -> fastgate_schedule::model::Lease {
        let mut ticket = Ticket::fixture(run, 4, bytes);
        ticket.ask.threads_min = 1;
        ticket.seq = seq;
        ticket.parent = parent.cloned();
        fastgate_schedule::model::Lease::fixture(ticket, 2)
    }

    #[test]
    fn a_damaged_nearer_grant_never_falls_back_to_an_explicit_grandparent() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(&dir.path().join("queue")).unwrap();
        let grand_slice = dir.path().join("grand.slice");
        let near_slice = grand_slice.join("grand-near.slice");
        let caller = near_slice.join("payload.scope");
        let mut grand = grant("grand", 1, 400, None);
        grand
            .ticket
            .needs
            .push(fastgate_schedule::model::EXPLICIT_SHARE.to_owned());
        assert!(grand.ticket.explicit_share());
        let registration = grand.ticket.registration();
        let near = grant("near", 2, 200, Some(&registration));
        let a = store.admission().unwrap();
        let hold = |lease: &fastgate_schedule::model::Lease, slice: PathBuf| {
            let mut launch = LaunchRecord::admitted();
            launch.registered = Some(lease.ticket.seq);
            launch.stage = crate::store::Stage::Running;
            launch.slice_dir = Some(slice);
            store.write_lease_with_launch(&a, lease, &launch).unwrap()
        };
        let _grand = hold(&grand, grand_slice);
        let _near = hold(&near, near_slice);
        a.release().unwrap();
        let scan = store.scan().unwrap();
        assert!(
            super::super::verify_nearest(&scan, &caller, &near.ticket.registration(), true).is_ok()
        );
        assert!(
            super::super::verify_nearest(&scan, &caller, &registration, true)
                .unwrap_err()
                .cause
                .contains("nearest verified grant")
        );
        for path in [store.launch_path(near.run()), store.lease_path(near.run())] {
            let original = std::fs::read(&path).unwrap();
            std::fs::write(&path, "unreadable nearer claim").unwrap();
            let scan = store.scan().unwrap();
            let recheck =
                super::super::verify_nearest(&scan, &caller, &registration, true).unwrap_err();
            let discovery = super::super::discover(&store, &caller).unwrap_err();
            for error in [discovery, recheck] {
                assert_eq!(error.code.id, code::UNREADABLE_ENTRY.id);
                assert!(error.cause.contains("near"), "{}", error.cause);
            }
            std::fs::write(path, original).unwrap();
        }
    }

    // Built on cgroup files; a host with no cgroup tree reads none of them.
    #[cfg(all(test, target_os = "linux"))]
    mod cgroup_pressure {
        use super::*;

        #[test]
        fn external_memory_is_never_offered_to_children() {
            const MIB: u64 = 1 << 20;
            let dir = tempfile::tempdir().unwrap();
            let store = Store::at(&dir.path().join("queue")).unwrap();
            let group = dir.path().join("parent.slice");
            std::fs::create_dir(&group).unwrap();
            std::fs::write(group.join("memory.max"), (300 * MIB).to_string()).unwrap();
            std::fs::write(group.join("memory.current"), "0").unwrap();
            std::fs::write(group.join("memory.swap.max"), "0").unwrap();
            let fastgate_base::fs::file::FileId { device, inode } =
                crate::store::identity(&group).unwrap();
            let parent = grant("parent", 1, 400 * MIB, None);
            let registration = parent.ticket.registration();
            let mut launch = LaunchRecord::admitted();
            launch.registered = Some(registration.seq);
            launch.stage = crate::store::Stage::Running;
            launch.slice_dir = Some(group.clone());
            launch.slice_ownership = crate::scope::SliceOwnership::Owned {
                device,
                inode,
                invocation: "a".repeat(32),
            };
            let mut wire = serde_json::to_value(launch).unwrap();
            wire["external_memory"] = serde_json::json!(100 * MIB);
            let launch = serde_json::from_value(wire).unwrap();
            let a = store.admission().unwrap();
            let _held = store.write_lease_with_launch(&a, &parent, &launch).unwrap();
            a.release().unwrap();
            let scan = store.scan().unwrap();
            assert_eq!(scan.leases[0].lease.grant.memory, 400 * MIB);
            assert_eq!(
                store.enclosing_memory(&scan, &registration).unwrap().0,
                300 * MIB
            );
            assert_eq!(store.child_room(&scan, &registration).unwrap(), 300 * MIB);
            std::fs::write(group.join("memory.max"), (400 * MIB).to_string()).unwrap();
            assert!(store.child_room(&scan, &registration).is_err());
        }

        #[test]
        fn a_sibling_pressure_spike_retries_handoff_with_the_original_deadline() {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::at(&dir.path().join("queue")).unwrap();
            let group = dir.path().join("parent.slice");
            std::fs::create_dir(&group).unwrap();
            let cap =
                |memory: u64| std::fs::write(group.join("memory.max"), memory.to_string()).unwrap();
            const MIB: u64 = 1 << 20;
            cap(400 * MIB);
            let current =
                |used: u64| std::fs::write(group.join("memory.current"), used.to_string()).unwrap();
            current(100 * MIB);
            let fastgate_base::fs::file::FileId { device, inode } =
                crate::store::identity(&group).unwrap();
            let parent = grant("parent", 1, 400 * MIB, None);
            let registration = parent.ticket.registration();
            let mut launch = crate::store::LaunchRecord::admitted();
            launch.registered = Some(registration.seq);
            launch.stage = crate::store::Stage::Running;
            launch.slice_dir = Some(group.clone());
            launch.slice_ownership = crate::scope::SliceOwnership::Owned {
                device,
                inode,
                invocation: "a".repeat(32),
            };
            let first = grant("first", 2, 140 * MIB, Some(&registration));
            let second = grant("second", 3, 140 * MIB, Some(&registration));
            let a = store.admission().unwrap();
            let _parent = store.write_lease_with_launch(&a, &parent, &launch).unwrap();
            let _first = store.write_lease(&a, &first).unwrap();
            let _second = store.write_lease(&a, &second).unwrap();
            a.release().unwrap();
            let starter = second.ticket.registration();
            let check = || {
                let _a = store.admission().unwrap();
                store.check_child_capacity(&store.scan().unwrap(), &starter)
            };
            assert!(check().is_ok());
            current(180 * MIB);
            let block = check().unwrap_err();
            assert_eq!(block.code.id, code::WOULD_WAIT.id);
            assert!(
                block
                    .cause
                    .contains(&fastgate_base::format::bytes(220 * MIB))
                    && block
                        .cause
                        .contains(&fastgate_base::format::bytes(280 * MIB)),
                "{}",
                block.cause
            );
            let deadline =
                crate::launch::StartWait::deadline_after(std::time::Duration::from_secs(5))
                    .unwrap();
            let mut attempts = 0;
            let no_wait = crate::launch::check_start(Some(deadline), false, |_| {
                attempts += 1;
                check()
            })
            .unwrap_err();
            assert_eq!(attempts, 1, "no-wait must not retry");
            assert_eq!(no_wait.code.id, code::WOULD_WAIT.id);
            crate::launch::check_start(Some(deadline), true, |end| {
                assert_eq!(end, Some(deadline));
                attempts += 1;
                if attempts == 3 {
                    let a = store.admission().unwrap();
                    current(100 * MIB);
                    a.release().unwrap();
                }
                check()
            })
            .unwrap();
            cap(139 * MIB);
            let error = check().unwrap_err();
            assert_eq!(error.code.id, code::NEVER_FITS.id);
            assert!(
                error.cause.contains("second")
                    && error
                        .cause
                        .contains(&fastgate_base::format::bytes(139 * MIB))
            );
        }
    }

    #[test]
    fn child_handoff_requires_the_exact_starter_and_an_intact_sibling_inventory() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path()).unwrap();
        let parent = grant("parent", 1, 400, None).ticket.registration();
        let sibling = grant("sibling", 2, 200, Some(&parent));
        let starter = grant("starter", 3, 200, Some(&parent));
        let id = starter.ticket.registration();
        let admission = store.admission().unwrap();
        let _sibling = store.write_lease(&admission, &sibling).unwrap();
        let scan = store.scan().unwrap();
        let missing = store.check_child_capacity(&scan, &id).unwrap_err();
        assert!(missing.cause.contains("starting registration"));
        let _starter = store.write_lease(&admission, &starter).unwrap();
        std::fs::write(store.lease_path(sibling.run()), "unreadable live claim").unwrap();
        let scan = store.scan().unwrap();
        let damaged = store.check_child_capacity(&scan, &id).unwrap_err();
        assert_eq!(
            damaged.code.id,
            fastgate_diag::codes::queue::UNREADABLE_ENTRY.id
        );
        assert!(damaged.cause.contains("sibling"));
    }

    #[test]
    fn only_a_positive_share_marker_can_authorize_inheritance() {
        let mut record = grant("previous-binary", 1, 400, None);
        assert!(
            !record.ticket.explicit_share(),
            "old records carry no sharing permission"
        );
        record
            .ticket
            .needs
            .push(fastgate_schedule::model::EXPLICIT_SHARE.to_owned());
        assert!(record.ticket.explicit_share());
        record
            .ticket
            .needs
            .push(fastgate_schedule::model::APPLICATION_GRANT.to_owned());
        assert!(
            !record.ticket.explicit_share(),
            "managed grants remain independent"
        );
        record
            .ticket
            .needs
            .retain(|need| need != fastgate_schedule::model::APPLICATION_GRANT);
        record.ticket.parent = Some(grant("outside", 0, 400, None).ticket.registration());
        assert!(
            !record.ticket.explicit_share(),
            "independent children may not share"
        );
    }

    #[test]
    fn four_full_grant_requests_cannot_wait_for_memory_their_parent_holds() {
        let parent = Registration {
            run: fastgate_base::RunId::new("parent").unwrap(),
            seq: 1,
            ledger_root: None,
        };
        for n in 0..4 {
            let run = fastgate_base::RunId::new(&format!("typecheck-{n}")).unwrap();
            let error = check_request(&parent, &run, 4 << 30, (4 << 30) - (315 << 20)).unwrap_err();
            assert_eq!(error.code.id, fastgate_diag::codes::queue::NEVER_FITS.id);
            assert!(
                error.cause.contains(run.as_str()) && error.cause.contains("enclosing run parent")
            );
        }
    }
}
