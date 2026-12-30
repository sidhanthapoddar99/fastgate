//! Bounds captured bytes across children.

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

pub const MAX_OUTPUT: usize = 64 * 1024 * 1024;

/// A cumulative allowance charged before any reader retains a chunk. Its clones share it.
#[derive(Clone)]
pub struct ByteBudget(Arc<Bytes>);

struct Bytes {
    left: AtomicUsize,
    limit: AtomicUsize,
}

impl ByteBudget {
    pub fn new(bytes: usize) -> Self {
        let limit = bytes.min(MAX_OUTPUT);
        Self(Arc::new(Bytes {
            left: AtomicUsize::new(limit),
            limit: AtomicUsize::new(limit),
        }))
    }

    /// Reserve room for requested progress records without refunding earlier output.
    pub fn allow_extra(&self, bytes: usize) {
        let grow = |limit: usize| limit.saturating_add(bytes).min(MAX_OUTPUT);
        let old = self
            .0
            .limit
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |old| Some(grow(old)))
            .expect("the limit can only grow");
        self.0.left.fetch_add(grow(old) - old, Ordering::Relaxed);
    }

    pub fn limit(&self) -> usize {
        self.0.limit.load(Ordering::Relaxed)
    }

    pub(in crate::process) fn charge(&self, bytes: usize) -> bool {
        self.0
            .left
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
                left.checked_sub(bytes)
            })
            .is_ok()
    }
}

impl From<usize> for ByteBudget {
    fn from(bytes: usize) -> Self {
        Self::new(bytes)
    }
}

#[test]
fn extra_lines_share_the_same_capture_and_do_not_reset_it() {
    let budget = ByteBudget::new(512);
    let child = budget.clone();
    assert!(child.charge(500));
    budget.allow_extra(60_000 * 350);
    assert!(child.charge(60_000 * 350));
    assert!(!budget.charge(13));
    assert!(budget.charge(12));
    budget.allow_extra(usize::MAX);
    assert_eq!(child.limit(), MAX_OUTPUT);
}
