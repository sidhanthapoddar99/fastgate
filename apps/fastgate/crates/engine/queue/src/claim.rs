use crate::model::{Ask, LockMode, Slot};

/// The slots and locks `inner` asks for that the enclosing run's `held` asks, its own and the
/// claims made for it, do not hold, as a claim of fixed counts for the enclosing run's `threads`:
/// only what is missing, because what it holds is already counted against the pool. A lock held
/// shared that is asked for exclusively is an error, named: the claim would wait on the enclosing
/// run itself.
pub(crate) fn uncovered(held: &[&Ask], inner: &Ask, threads: u32) -> Result<Ask, ClaimError> {
    let mut claim = Ask {
        threads_min: 0,
        threads_max: 0,
        memory: 0,
        temp: None,
        slots: Default::default(),
        locks: Default::default(),
        alone: false,
    };
    for (name, slot) in &inner.slots {
        let need = slot.taken(threads);
        let recorded = held.iter().filter_map(|a| a.slots.get(name));
        let have = recorded
            .clone()
            .map(|s| s.taken(threads))
            .fold(0, u32::saturating_add);
        let existing_cap = recorded.map(|s| s.capacity).min().unwrap_or(u32::MAX);
        let capacity = existing_cap.min(slot.capacity);
        if have.max(need) > capacity {
            return Err(ClaimError::Pool(name.clone(), have.max(need), capacity));
        }
        if need > have || capacity < existing_cap {
            claim.slots.insert(
                name.clone(),
                Slot {
                    count: need.saturating_sub(have),
                    capacity,
                    per_thread: false,
                },
            );
        }
    }
    for (name, mode) in &inner.locks {
        let mode_held = held
            .iter()
            .filter_map(|a| a.locks.get(name))
            .max_by_key(|m| match m {
                LockMode::Shared => 0,
                LockMode::Exclusive => 1,
            });
        match (mode_held, mode) {
            (Some(LockMode::Exclusive), _) | (Some(LockMode::Shared), LockMode::Shared) => {}
            (Some(LockMode::Shared), LockMode::Exclusive) => {
                return Err(ClaimError::Lock(name.clone()));
            }
            (None, m) => {
                claim.locks.insert(name.clone(), *m);
            }
        }
    }
    Ok(claim)
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ClaimError {
    Lock(String),
    Pool(String, u32, u32),
}

impl std::fmt::Display for ClaimError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Lock(name) => write!(f, "the lock `{name}` exclusively"),
            Self::Pool(name, need, capacity) => {
                write!(f, "{need} slots from `{name}` with capacity {capacity}")
            }
        }
    }
}
