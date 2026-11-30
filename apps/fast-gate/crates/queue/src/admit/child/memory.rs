//! A parent's available child capacity keeps its own memory charge alongside every live claim.

use crate::machine::cgroup;
use crate::model::{Registration, Ticket};
use crate::store::{LaunchRecord, Scan, Store};
use fast_gate_diag::Result;
use rustix::fd::OwnedFd;
use std::path::PathBuf;

impl Store {
    pub(super) fn child_request_limit(&self, parent: &Registration) -> Result<u64> {
        let scan = self.scan()?;
        scan.require_complete()?;
        self.permanent_child_limit(&scan, parent)
    }

    pub(super) fn permanent_child_limit(&self, scan: &Scan, parent: &Registration) -> Result<u64> {
        let (grant, launch, pin) = self.enclosing_memory(scan, parent)?;
        let dir = launch.slice_dir.as_deref().expect("pinned enclosing slice");
        let own = cgroup::own()?;
        let relative = own
            .strip_prefix(dir)
            .map_err(|_| super::refused(parent, "the caller is outside the enclosing cgroup"))?;
        let scope = launch.scope.filter(|name| {
            crate::scope::Slice::from_dir(dir).is_some_and(|slice| slice.scope == *name)
        });
        cgroup::child_upper_bound(pin, grant, relative.to_path_buf(), scope.map(PathBuf::from))
            .map_err(|why| super::refused(parent, &why.to_string()))
    }

    fn enclosing_memory(
        &self,
        scan: &Scan,
        parent: &Registration,
    ) -> Result<(u64, LaunchRecord, OwnedFd)> {
        let lease = live(scan, parent)
            .ok_or_else(|| super::refused(parent, "the enclosing grant is no longer live"))?;
        let launch = self.registered_launch(parent)?;
        let dir = launch
            .slice_dir
            .as_ref()
            .ok_or_else(|| super::refused(parent, "the enclosing cgroup is missing"))?;
        let pin = launch
            .slice_ownership
            .pin(dir)
            .map_err(|why| super::refused(parent, &why))?;
        Ok((lease.grant.memory, launch, pin))
    }

    pub(crate) fn sample_child_rooms(&self, scan: &mut Scan, tickets: &[Ticket]) {
        for parent in tickets.iter().filter_map(Ticket::allocation_parent) {
            if !scan.child_rooms.contains_key(parent) {
                let reading = self.child_room(scan, parent).map_err(|error| error.cause);
                scan.child_rooms.insert(parent.clone(), reading);
            }
        }
    }

    pub(crate) fn check_child_capacity(
        &self,
        scan: &Scan,
        registration: &Registration,
    ) -> Result<()> {
        let mut lease = live(scan, registration).ok_or_else(|| {
            super::refused(
                registration,
                "the starting registration is absent from the live inventory",
            )
        })?;
        if lease.ticket.allocation_parent().is_none() {
            return Ok(());
        }
        scan.require_complete()?;
        while let Some(parent) = lease.ticket.allocation_parent() {
            if parent.seq >= lease.ticket.seq {
                return Err(super::refused(
                    parent,
                    "the enclosing grants are out of order",
                ));
            }
            let room = self.child_room(scan, parent)?;
            let claims = claims_for(scan, parent);
            check_room(parent, claims, room)?;
            lease = live(scan, parent)
                .ok_or_else(|| super::refused(parent, "the enclosing grant is no longer live"))?;
        }
        Ok(())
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
    run: &crate::RunId,
    need: u64,
    room: u64,
) -> Result<()> {
    if need > room {
        return Err(fast_gate_diag::Diagnostic::error(
            &fast_gate_diag::codes::queue::NEVER_FITS,
            format!(
                "run {run} needs {} from enclosing run {}, and that run's own memory use leaves {}",
                crate::bytes(need),
                parent.run,
                crate::bytes(room)
            ),
        )
        .into());
    }
    Ok(())
}

pub(super) fn live<'a>(
    scan: &'a Scan,
    registration: &Registration,
) -> Option<&'a crate::model::Lease> {
    scan.leases
        .iter()
        .map(|entry| &entry.lease)
        .find(|lease| lease.ticket.registration() == *registration)
}

fn claims_for(scan: &Scan, parent: &Registration) -> u64 {
    let children = scan
        .leases
        .iter()
        .filter(|entry| entry.lease.ticket.allocation_parent() == Some(parent))
        .map(|entry| entry.lease.grant.memory);
    let outputs = scan
        .output_debits
        .iter()
        .filter(|output| output.parent.as_ref() == Some(parent))
        .map(|output| output.retained_ram.saturating_add(output.reader_memory));
    children.chain(outputs).fold(0, u64::saturating_add)
}

fn check_room(parent: &Registration, claims: u64, room: u64) -> Result<()> {
    if claims > room {
        return Err(super::refused(
            parent,
            &format!(
                "its live child allocations need {} and now have room for {}",
                crate::bytes(claims),
                crate::bytes(room)
            ),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grant(
        run: &str,
        seq: u64,
        bytes: u64,
        parent: Option<&Registration>,
    ) -> crate::model::Lease {
        serde_json::from_value(serde_json::json!({
            "format": 1, "run": run, "seq": seq, "parent": parent,
            "who": {
                "project": "fixture", "worktree": "/checkout", "target": run,
                "class": "suite", "priority": "normal", "pid": 1, "pid_start": 1
            },
            "ask": { "threads_min": 1, "threads_max": 4, "memory": bytes },
            "asked_at_ms": 1,
            "grant": { "threads": 2, "memory": bytes, "at_ms": 2 }
        }))
        .unwrap()
    }

    #[test]
    fn a_lowered_limit_blocks_handoff_even_when_each_child_fits_by_itself() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(&dir.path().join("queue")).unwrap();
        let group = dir.path().join("parent.slice");
        std::fs::create_dir(&group).unwrap();
        let cap =
            |memory: u64| std::fs::write(group.join("memory.max"), memory.to_string()).unwrap();
        cap(8 << 30);
        std::fs::write(group.join("memory.current"), "0").unwrap();
        let (device, inode) = crate::store::identity(&group).unwrap();
        let parent = grant("parent", 1, 8 << 30, None);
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
        let first = grant("first", 2, 4 << 30, Some(&registration));
        let second = grant("second", 3, 4 << 30, Some(&registration));
        let a = store.admission().unwrap();
        let _parent = store.write_lease_with_launch(&a, &parent, &launch).unwrap();
        let _first = store.write_lease(&a, &first).unwrap();
        let _second = store.write_lease(&a, &second).unwrap();
        let scan = store.scan().unwrap();
        let starter = second.ticket.registration();
        assert!(store.check_child_capacity(&scan, &starter).is_ok());
        cap(6 << 30);
        let error = store.check_child_capacity(&scan, &starter).unwrap_err();
        assert!(error.cause.contains("8.0 GiB") && error.cause.contains("6.0 GiB"));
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
            fast_gate_diag::codes::queue::UNREADABLE_ENTRY.id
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
            .push(crate::model::EXPLICIT_SHARE.to_owned());
        assert!(record.ticket.explicit_share());
        record
            .ticket
            .needs
            .push(crate::model::APPLICATION_GRANT.to_owned());
        assert!(
            !record.ticket.explicit_share(),
            "managed grants remain independent"
        );
        record
            .ticket
            .needs
            .retain(|need| need != crate::model::APPLICATION_GRANT);
        record.ticket.parent = Some(grant("outside", 0, 400, None).ticket.registration());
        assert!(
            !record.ticket.explicit_share(),
            "independent children may not share"
        );
    }

    #[test]
    fn four_full_grant_requests_cannot_wait_for_memory_their_parent_holds() {
        let parent = Registration {
            run: crate::RunId::new("parent").unwrap(),
            seq: 1,
            ledger_root: None,
        };
        for n in 0..4 {
            let run = crate::RunId::new(&format!("typecheck-{n}")).unwrap();
            let error = check_request(&parent, &run, 4 << 30, (4 << 30) - (315 << 20)).unwrap_err();
            assert_eq!(error.code.id, fast_gate_diag::codes::queue::NEVER_FITS.id);
            assert!(
                error.cause.contains(run.as_str()) && error.cause.contains("enclosing run parent")
            );
        }
    }
}
