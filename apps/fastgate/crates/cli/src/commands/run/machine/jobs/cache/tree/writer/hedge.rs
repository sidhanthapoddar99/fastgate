//! Retired samples can disprove a pass even if optional recording was refused.

use super::{Driver, RunId, Session, proof};
use crate::commands::run::machine::jobs::{Failure, cache::tree::Authorization, reports::Packet};
use fastgate_tree::Digest;

impl Session<'_> {
    pub(in crate::commands::run::machine::jobs) fn note_landing_disagreement(&self) {
        self.landing_disagreement.store(true, std::sync::atomic::Ordering::Release);
    }

    pub(in crate::commands::run::machine::jobs) fn landing_disagreed(&self) -> bool {
        self.landing_disagreement.load(std::sync::atomic::Ordering::Acquire)
    }

    pub(in crate::commands::run::machine::jobs) fn verify_landing_sample(
        &self,
        driver: &Driver<'_, '_, '_>,
        target: &str,
        packet: &mut Packet,
        sample: Option<crate::commands::worktree_cache::Sampled>,
    ) -> Result<bool, Failure> {
        let Some(sample) = sample.filter(|_| driver.work.landing_reuse) else {
            return Ok(false);
        };
        let changed_counts = proof::verified_green_counts(driver, target, packet)
            .is_some_and(|counts| (counts.passed, counts.skipped) != sample.counts);
        if !changed_counts && !proof::disagreed(packet) {
            return Ok(false);
        }
        let why = format!("the sample for {target} disagreed with its previously verified counts or verdict");
        if let Ok(Some(store)) = fastgate_reuse::open_existing_store(driver.home, driver.work.project)
            && store.generation() == sample.generation
            && let Err(error) = store.quarantine(&Digest(sample.weak), &why)
        {
            crate::frame::emit::write_diagnostic(&error);
        }
        if let Some(run) = packet.worker.document["run_id"].as_str().and_then(|run| RunId::new(run).ok()) {
            self.cancel(&run);
        }
        self.note_landing_disagreement();
        packet.mark_landing_disagreement(why)?;
        Ok(true)
    }

    pub(in crate::commands::run::machine::jobs) fn refuse_hedge(
        &self,
        run: &RunId,
        requested: &Authorization,
        cases: &[(fastgate_run::CaseId, fastgate_run::verdict::CaseStatus)],
    ) -> bool {
        let failed: Vec<_> = cases.iter().filter_map(|(id, status)| {
            (*status == fastgate_run::verdict::CaseStatus::Failed)
                .then(|| requested.hedge.get(id)).flatten()
        }).collect();
        if failed.is_empty() {
            return false;
        }
        let state = self.state();
        let begun = state.begun.get(run.as_str()).and_then(|entry| entry.as_ref().ok());
        if let Some(store) = self.resources.store().filter(|_| begun.is_some_and(|begun| begun.weak == requested.weak)) {
            // Keep the attempt's pending mark open through the refusal.
            let result = store.quarantine(&requested.weak, "a hedged Rust case failed")
                .and_then(|_| failed.into_iter().try_for_each(|proof| store.refuse(&proof.class.key).map(|_| ())));
            if let Err(why) = result {
                crate::frame::emit::write_diagnostic(&why);
            }
        }
        true
    }

}
