use crate::model::{Ask, Slot};

/// The slots `inner` asks for that the enclosing run's `held` asks, its own and the claims made for
/// it, do not hold, as a claim of fixed counts for the enclosing run's `threads`: only what is
/// missing, because what it holds is already counted against the pool. A pool that is too small for
/// both is an error, named: the claim would wait on the enclosing run itself.
pub fn uncovered(held: &[&Ask], inner: &Ask, threads: u32) -> Result<Ask, ClaimError> {
    let mut claim = Ask::none();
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
            return Err(ClaimError {
                pool: name.clone(),
                need: have.max(need),
                capacity,
            });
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
    Ok(claim)
}

/// A pool that can never hold what a nested claim needs of it.
#[derive(Debug, PartialEq, Eq)]
pub struct ClaimError {
    pool: String,
    need: u32,
    capacity: u32,
}

impl std::fmt::Display for ClaimError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            pool,
            need,
            capacity,
        } = self;
        write!(f, "{need} slots from `{pool}` with capacity {capacity}")
    }
}
