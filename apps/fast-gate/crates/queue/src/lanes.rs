//! Build lane primitives for the machine coordinator.

pub mod capture;
mod cargo;
mod fs;
mod journal;
mod mirror;
mod pins;

pub(crate) use mirror::without_submounts;

pub use cargo::{ApprovedCargo, CargoAnchor, ManagedCargo, RetiredCargo, StartedCargo};
pub use fs::RootIdentity;
pub use journal::LaneJournal;
#[cfg(feature = "test-machine")]
pub use mirror::NoexecCheckout;
pub use mirror::{
    CacheSourceUse, CachedSource, DirectoryProjection, EnteredSource, Mirror, MirrorManifest,
    MountIntent, PublicationStartupError, PublishedSource, Snapshot, Source, SourceChange,
    SourceDelta, SourceExecution, SourceGrant, SourceMount,
};
pub use pins::{Generation, LanePins, PinError, SourceIntent};

use fast_gate_home::ProjectId;
use std::io;
use std::num::NonZeroU16;

/// A fixed slot in one project's shared pool, independent of its checkout or build settings.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct LaneId {
    project: ProjectId,
    slot: u16,
}

impl LaneId {
    pub fn project(&self) -> &ProjectId {
        &self.project
    }

    pub fn slot(&self) -> u16 {
        self.slot
    }
}

/// Digest of the resolved build route. Source identity and Cargo freshness are checked separately.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BuildKey(pub [u8; 32]);

/// A coordinator's current observation of one slot, in slot order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LaneStatus {
    Empty,
    Idle {
        key: BuildKey,
        /// Ordering within the current coordinator epoch.
        last_used: u64,
    },
    Held,
    Quarantined,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Placement {
    /// Settings match. Warm reuse still requires source and output checks.
    Compatible,
    Empty,
    /// The occupied slot needs verified retirement before allocating replacement storage.
    Replace,
}

#[derive(Debug, Eq, PartialEq)]
pub struct LaneChoice {
    pub lane: LaneId,
    pub placement: Placement,
}

/// Applies the configured per-project bound to the coordinator's authoritative slot snapshot.
pub struct LanePool {
    project: ProjectId,
    count: NonZeroU16,
}

impl LanePool {
    pub fn new(project: ProjectId, count: NonZeroU16) -> Self {
        Self { project, count }
    }

    /// Prefer the most recently used compatible slot, then an empty slot, then the oldest
    /// eligible slot. This makes no claims. The coordinator selects and pins in one admission
    /// decision with the resource and storage grants.
    pub fn choose(&self, key: BuildKey, slots: &[LaneStatus]) -> io::Result<Option<LaneChoice>> {
        if slots.len() != usize::from(self.count.get()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "lane catalog does not match the configured pool size",
            ));
        }
        Ok((0..self.count.get())
            .zip(slots)
            .filter_map(|(slot, status)| {
                rank(*status, key).map(|(rank, age, placement)| ((rank, age, slot), placement))
            })
            .min_by_key(|(sort, _)| *sort)
            .map(|((_, _, slot), placement)| LaneChoice {
                lane: LaneId {
                    project: self.project.clone(),
                    slot,
                },
                placement,
            }))
    }
}

fn rank(status: LaneStatus, requested: BuildKey) -> Option<(u8, u64, Placement)> {
    match status {
        LaneStatus::Idle { key, last_used } if key == requested => {
            Some((0, u64::MAX - last_used, Placement::Compatible))
        }
        LaneStatus::Empty => Some((1, 0, Placement::Empty)),
        LaneStatus::Idle { last_used, .. } => Some((2, last_used, Placement::Replace)),
        LaneStatus::Held | LaneStatus::Quarantined => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: BuildKey = BuildKey([1; 32]);
    const B: BuildKey = BuildKey([2; 32]);

    fn pool(project: &str, count: u16) -> LanePool {
        LanePool::new(
            ProjectId::explicit(project).unwrap(),
            NonZeroU16::new(count).unwrap(),
        )
    }

    fn idle(key: BuildKey, last_used: u64) -> LaneStatus {
        LaneStatus::Idle { key, last_used }
    }

    #[test]
    fn ranks_compatible_then_empty_then_oldest_replacement() {
        let pool = pool("project", 4);
        let mut slots = [idle(A, 20), idle(A, 30), LaneStatus::Empty, idle(B, 10)];
        let compatible = pool.choose(A, &slots).unwrap().unwrap();
        assert_eq!(compatible.placement, Placement::Compatible);
        assert_eq!(compatible.lane.slot(), 1);

        let key = BuildKey([3; 32]);
        let empty = pool.choose(key, &slots).unwrap().unwrap();
        assert_eq!(empty.placement, Placement::Empty);
        assert_eq!(empty.lane.slot(), 2);

        slots[2] = LaneStatus::Held;
        let replacement = pool.choose(key, &slots).unwrap().unwrap();
        assert_eq!(replacement.placement, Placement::Replace);
        assert_eq!(replacement.lane.slot(), 3);
    }

    #[test]
    fn busy_and_quarantined_slots_never_grow_the_pool() {
        let pool = pool("project", 2);
        let slots = [LaneStatus::Held, LaneStatus::Quarantined];
        assert_eq!(pool.choose(A, &slots).unwrap(), None);
        assert_eq!(pool.choose(B, &slots).unwrap(), None);
        assert!(pool.choose(A, &slots[..1]).is_err());
    }

    #[test]
    fn slot_identity_stays_fixed_across_keys_and_separate_across_projects() {
        let slots = [LaneStatus::Empty];
        let pool_a = pool("project-a", 1);
        let pool_b = pool("project-b", 1);
        let first = pool_a.choose(A, &slots).unwrap().unwrap().lane;
        let second = pool_a.choose(B, &slots).unwrap().unwrap().lane;
        let other_project = pool_b.choose(A, &slots).unwrap().unwrap().lane;
        assert_eq!(first, second);
        assert_ne!(first, other_project);
        assert_eq!(first.project().as_str(), "project-a");
    }
}
