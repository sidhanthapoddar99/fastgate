//! Immutable claims made by ancestors that cannot retire before their child.

use crate::store::Scan;
use fastgate_base::RunId;
use fastgate_diag::Result;
use fastgate_schedule::model::{Ask, Lease, LockMode, Registration};

pub(super) fn check(scan: &Scan, ask: &Ask, parent: &Registration, run: &RunId) -> Result<()> {
    let mut held = Vec::new();
    let mut next = Some(parent);
    let mut child_seq = u64::MAX;
    while let Some(ancestor) = next {
        if ancestor.seq >= child_seq {
            return Err(super::refused(
                ancestor,
                "the enclosing grants are out of order",
            ));
        }
        let active = scan
            .registered(ancestor)
            .ok_or_else(|| super::refused(ancestor, "the enclosing grant is missing"))?;
        if ancestor == parent && ask.threads_min > active.charged_threads() {
            let why = format!(
                "it needs {} threads but the enclosing grant holds {}",
                ask.threads_min,
                active.charged_threads()
            );
            return Err(super::impossible(parent, run, &why));
        }
        if ask.locks.is_empty() && ask.slots.is_empty() {
            return Ok(());
        }
        let lease = &active.lease;
        held.push((lease.run(), lease));
        held.extend(
            scan.leases
                .iter()
                .map(|entry| &entry.lease)
                .filter(|claim| claim.ticket.supplemental_parent() == Some(ancestor))
                .map(|claim| (lease.run(), claim)),
        );
        child_seq = ancestor.seq;
        next = lease.ticket.allocation_parent();
    }
    if let Some(why) = held_conflict(ask, &held) {
        return Err(super::impossible(parent, run, &why));
    }
    Ok(())
}

fn held_conflict(ask: &Ask, ancestors: &[(&RunId, &Lease)]) -> Option<String> {
    for (name, mode) in &ask.locks {
        let holder =
            ancestors.iter().find(|(_, lease)| {
                lease.ticket.ask.locks.get(name).is_some_and(|held| {
                    *held == LockMode::Exclusive || *mode == LockMode::Exclusive
                })
            });
        if let Some((run, _)) = holder {
            return Some(format!(
                "it needs lock `{name}`, held by enclosing run {run}"
            ));
        }
    }
    for (name, slot) in &ask.slots {
        let mut used = 0_u32;
        let mut capacity = slot.capacity;
        for (_, lease) in ancestors {
            if let Some(held) = lease.ticket.ask.slots.get(name) {
                used = used.saturating_add(held.taken(lease.grant.threads));
                capacity = capacity.min(held.capacity);
            }
        }
        let need = slot.taken(ask.threads_min);
        let free = capacity.saturating_sub(used);
        if need > free {
            return Some(format!(
                "it needs {need} of `{name}`, and grants above it leave {free} of {capacity}"
            ));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_schedule::model::{Slot, Ticket};

    #[test]
    fn child_requests_above_a_narrowed_grant_never_wait_for_returned_threads() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::Store::at(dir.path()).unwrap();
        let mut parent = fixture_parent();
        parent.ticket.ask.slots.clear();
        parent.ticket.ask.locks.clear();
        let admission = store.admission().unwrap();
        let _holder = store.write_lease(&admission, &parent).unwrap();
        let mut scan = store.scan().unwrap();
        let ask = &mut parent.ticket.ask.clone();
        let run = RunId::new("inner").unwrap();
        let id = parent.ticket.registration();
        scan.leases[0].remaining_threads = Some(1);
        let error = check(&scan, ask, &id, &run).unwrap_err();
        assert_eq!(error.code.id, fastgate_diag::codes::queue::NEVER_FITS.id);
        ask.threads_min = 1;
        check(&scan, ask, &id, &run).unwrap();
    }

    #[test]
    fn supplemental_claims_are_fixed_even_when_the_parent_ticket_is_clear() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::Store::at(dir.path()).unwrap();
        let parent = fixture_parent();
        let parent_id = parent.ticket.registration();
        let mut claim = parent.clone();
        claim.ticket.run = RunId::new("extra-claims").unwrap();
        claim.ticket.seq = 2;
        claim.ticket.parent = Some(parent_id.clone());
        claim.ticket.ask.memory = 0;
        claim.ticket.ask.threads_min = 0;
        claim.ticket.ask.threads_max = 0;
        claim.grant.memory = 0;
        claim.grant.threads = 0;
        claim.ticket.ask.slots.get_mut("db").unwrap().per_thread = false;
        claim.ticket.ask.slots.get_mut("db").unwrap().count = 2;
        let mut parent = parent;
        parent.ticket.ask.locks.clear();
        parent.ticket.ask.slots.clear();
        let admission = store.admission().unwrap();
        let _parent = store.write_lease(&admission, &parent).unwrap();
        let _claim = store.write_lease(&admission, &claim).unwrap();
        let scan = store.scan().unwrap();
        let mut ask = fixture_parent().ticket.ask;
        let inner = RunId::new("inner").unwrap();
        let slot = check(&scan, &ask, &parent_id, &inner).unwrap_err();
        assert!(slot.cause.contains("`db`"), "{}", slot.cause);
        ask.locks.insert("schema".into(), LockMode::Exclusive);
        let lock = check(&scan, &ask, &parent_id, &inner).unwrap_err();
        assert!(lock.cause.contains("`schema`") && lock.cause.contains("parent"));
    }

    #[test]
    fn fixed_ancestor_claims_report_the_permanent_conflict_by_name() {
        let parent = fixture_parent();
        let mut ask = parent.ticket.ask.clone();
        assert!(
            held_conflict(&ask, &[(parent.run(), &parent)])
                .unwrap()
                .contains("`db`")
        );
        ask.locks.insert("schema".into(), LockMode::Exclusive);
        let reason = held_conflict(&ask, &[(parent.run(), &parent)]).unwrap();
        assert!(reason.contains("`schema`") && reason.contains("parent"));
    }

    fn fixture_parent() -> Lease {
        let mut ticket = Ticket::fixture("parent", 2, 100);
        ticket.seq = 1;
        let slot = Slot {
            count: 1,
            capacity: 3,
            per_thread: true,
        };
        ticket.ask.slots.insert("db".into(), slot);
        ticket.ask.locks.insert("schema".into(), LockMode::Shared);
        Lease::fixture(ticket, 2)
    }
}
