//! Bounds captured bytes across children.

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

pub const MAX_OUTPUT: usize = 64 * 1024 * 1024;

/// A cumulative allowance charged before any reader retains a chunk. Its clones share it.
#[derive(Clone)]
pub struct ByteBudget {
    left: Arc<AtomicUsize>,
    limit: usize,
}

impl ByteBudget {
    pub fn new(bytes: usize) -> Self {
        let limit = bytes.min(MAX_OUTPUT);
        Self {
            left: Arc::new(AtomicUsize::new(limit)),
            limit,
        }
    }

    /// The bytes it allowed when it was made.
    pub fn limit(&self) -> usize {
        self.limit
    }

    pub(in crate::process) fn charge(&self, bytes: usize) -> bool {
        self.left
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
