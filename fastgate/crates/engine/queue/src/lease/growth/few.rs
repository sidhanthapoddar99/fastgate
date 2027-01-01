//! What a look notes that leaves a run on few threads although the computer has room for more.

use super::CapacityEvents;
use crate::lease::Lease;
use crate::store::{Admission, LaunchRecord};
use fastgate_base::widths::{Cores, FewThreads};
use fastgate_diag::Result;
use fastgate_schedule::schedule::Spare;
use std::sync::atomic::Ordering;

impl CapacityEvents {
    /// Says whether a check is ready that only a thread keeps from its start. What waits in the run's
    /// table the looks see there.
    pub fn checks_wait(&self, wait: bool) {
        self.checks_wait.store(wait, Ordering::Release);
    }

    /// Notes what a look found that gave the run no more threads: whether there was room for more
    /// that it lacks by fastgate's count alone. The record changes only while that is so.
    pub(super) fn note_spare(
        &self,
        (lease, admission): (&Lease, &Admission),
        record: &mut LaunchRecord,
        found: Option<(Spare, u32)>,
        before: bool,
    ) -> Result<()> {
        let Some((spare, threads)) = found else {
            return Ok(());
        };
        let now_ms = crate::clock::boot_ms();
        let look = FewThreads {
            from_ms: now_ms,
            until_ms: now_ms,
            threads,
            most: spare.most,
            idle: Cores::of(spare.idle_cores),
            free_bytes: spare.free_memory,
            test_bytes: spare.each,
        };
        record.widths.push_few(look, before);
        lease.store.write_launch(admission, lease.run(), record)?;
        self.kept_on_few.store(true, Ordering::Release);
        Ok(())
    }
}
