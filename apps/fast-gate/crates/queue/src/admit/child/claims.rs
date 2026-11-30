//! Immutable claims made by ancestors that cannot retire before their child.

use crate::model::{Ask, Lease, LockMode};
use crate::store::Store;
use fast_gate_diag::Result;

pub(super) fn conflict(store: &Store, ask: &Ask, parent: Lease) -> Result<Option<String>> {
    if ask.locks.is_empty() && ask.slots.is_empty() {
        return Ok(None);
    }
    let mut ancestors = vec![parent];
    while let Some(parent) = ancestors
        .last()
        .and_then(|lease| lease.ticket.allocation_parent())
    {
        let child = ancestors
            .last()
            .expect("the chain starts at the direct parent");
        if parent.seq >= child.ticket.seq {
            return Err(super::refused(
                parent,
                "the enclosing grants are out of order",
            ));
        }
        let lease = store
            .read_lease(&store.lease_path(&parent.run))?
            .filter(|lease| lease.ticket.registration() == *parent)
            .ok_or_else(|| super::refused(parent, "the enclosing grant is missing"))?;
        ancestors.push(lease);
    }
    Ok(held_conflict(ask, &ancestors))
}

fn held_conflict(ask: &Ask, ancestors: &[Lease]) -> Option<String> {
    for (name, mode) in &ask.locks {
        let holder =
            ancestors.iter().find(|lease| {
                lease.ticket.ask.locks.get(name).is_some_and(|held| {
                    *held == LockMode::Exclusive || *mode == LockMode::Exclusive
                })
            });
        if let Some(lease) = holder {
            return Some(format!(
                "it needs lock `{name}`, held by enclosing run {}",
                lease.run()
            ));
        }
    }
    for (name, slot) in &ask.slots {
        let mut used = 0_u32;
        let mut capacity = slot.capacity;
        for lease in ancestors {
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
    fn fixed_ancestor_claims_report_the_permanent_conflict_by_name() {
        let parent: Lease = serde_json::from_value(serde_json::json!({
            "format": 1,
            "run": "parent",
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
        .unwrap();
        let mut ask = parent.ticket.ask.clone();
        assert!(
            held_conflict(&ask, std::slice::from_ref(&parent))
                .unwrap()
                .contains("`db`")
        );
        ask.locks.insert("schema".into(), LockMode::Exclusive);
        let reason = held_conflict(&ask, &[parent]).unwrap();
        assert!(reason.contains("`schema`") && reason.contains("parent"));
    }
}
