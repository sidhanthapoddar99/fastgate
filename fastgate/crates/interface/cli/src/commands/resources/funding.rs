//! The selection is already reduced to misses. Count private allocations,
//! including repeat uses of one definition in independent commands.
use super::{fault, recovery::Report};
use crate::commands::run::selected_leaves;
use crate::frame::spec::Failure;
use fastgate_diag::Result;
use fastgate_queue::Queue;
use fastgate_schedule::Request;
use fastgate_store::Home;
use fastgate_workspace::config::Loaded;

#[derive(Default)]
pub(in crate::commands) struct Budget {
    pub(in crate::commands) bytes: u64,
}

impl Budget {
    pub(in crate::commands) fn selected(loaded: &Loaded, names: &[String]) -> Result<Self> {
        if loaded.project.resource.is_empty() {
            return Ok(Self::default());
        }
        let counts = selected_leaves(&loaded.config, names)
            .map(|(name, _)| loaded.config.runs[name].resources.len());
        Self::for_counts(counts, loaded.container_memory())
    }

    pub(super) fn for_counts(counts: impl IntoIterator<Item = usize>, each: u64) -> Result<Self> {
        let count = counts
            .into_iter()
            .try_fold(0u64, |sum, n| sum.checked_add(n as u64));
        let bytes = count
            .and_then(|n| n.checked_mul(each))
            .ok_or_else(|| fault("container memory exceeds the supported range").boxed())?;
        Ok(Self { bytes })
    }

    pub(in crate::commands) fn runner(&self, grant: u64) -> Result<u64> {
        grant
            .checked_sub(self.bytes)
            .filter(|n| *n > 0)
            .ok_or_else(|| fault("container resources leave no room for the runner").boxed())
    }

    pub(in crate::commands) fn require(
        &self,
        request: &mut Request,
        queue: &Queue,
    ) -> std::result::Result<(), Failure> {
        if self.bytes == 0 {
            return Ok(());
        }
        let (_, ceiling) = queue.stable_capacity(request)?;
        self.runner(ceiling)?;
        request.ask.memory = request.ask.memory.saturating_add(self.bytes).min(ceiling);
        // An orphan can hold the very grant we need. Reconcile before waiting.
        let home = Home::open(&fastgate_store::locate()?)?;
        let mut report = Report::default();
        report.collect(&queue.store, &home, true)?;
        report.checked()
    }
}
