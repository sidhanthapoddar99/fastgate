//! Immutable claims made by ancestors that cannot retire before their child.

use crate::store::Scan;
use fastgate_base::RunId;
use fastgate_diag::Result;
use fastgate_schedule::model::{Ask, Lease, LockMode, Registration};

pub(super) fn check(scan: &Scan, ask: &Ask, parent: &Registration, run: &RunId) -> Result<()> {
    if ask.locks.is_empty() && ask.slots.is_empty() {
        return Ok(());
    }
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
        let lease = super::memory::live(scan, ancestor)
            .ok_or_else(|| super::refused(ancestor, "the enclosing grant is missing"))?;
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
        serde_json::from_value(serde_json::json!({
            "format": 1,
            "run": "parent",
            "seq": 1,
            "who": {
                "project": "p", "worktree": "/checkout", "target": "outer",
                "class": "suite", "priority": "normal", "pid": 1, "pid_start": 1
            },
            "ask": {
                "threads_min": 2, "threads_max": 2, "memory": 100,
                "locks": { "schema": "shared" },
                "slots": { "db": { "count": 1, "capacity": 3, "per_thread": true } }
            },
            "asked_at_ms": 1,
            "grant": { "threads": 2, "memory": 100, "at_ms": 2 }
        }))
        .unwrap()
    }
}
