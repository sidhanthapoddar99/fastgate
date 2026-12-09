//! Bounds captured bytes across children.

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

pub const MAX_OUTPUT: usize = 64 * 1024 * 1024;

/// A cumulative allowance charged before any reader retains a chunk.
#[derive(Clone)]
pub struct ByteBudget(Arc<AtomicUsize>);

impl ByteBudget {
    pub fn new(bytes: usize) -> Self {
        Self(Arc::new(AtomicUsize::new(bytes.min(MAX_OUTPUT))))
    }

    pub(in crate::process) fn charge(&self, bytes: usize) -> bool {
        self.0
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
