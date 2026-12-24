//! The block of an attempt while its target runs. A stop of the run ends the process from a thread of
//! its own, and the thread that runs the target never gets on. So the stop ends the attempt too.

use fastgate_base::sync::lock;
use fastgate_cache::ordinary::Block;
use fastgate_exec::process::owned;
use std::sync::{Arc, Mutex};

/// The block of an attempt, which a stop of the run takes away unless a case was red.
pub(crate) struct Held(Arc<Mutex<Option<Block>>>);

impl Held {
    pub(crate) fn new(block: Block) -> Self {
        let held = Self(Arc::new(Mutex::new(Some(block))));
        let block = Arc::clone(&held.0);
        owned::at_stop(move || {
            let mut block = lock(&block);
            if let Some(block) = block.take() {
                block.stopped();
            }
            // The process ends now. Whoever still wants to tell a red case waits here for that,
            // because no block says so any more.
            std::mem::forget(block);
        });
        held
    }

    /// Makes the block count for everyone. Asked before the first red case is told.
    pub(crate) fn let_go(&self) {
        if let Some(block) = lock(&self.0).as_mut() {
            block.let_go();
        }
    }

    /// The block, for the end of the attempt.
    pub(crate) fn take(self) -> Option<Block> {
        lock(&self.0).take()
    }
}
