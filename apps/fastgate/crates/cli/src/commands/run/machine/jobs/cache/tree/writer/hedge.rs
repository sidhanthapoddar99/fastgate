//! Retired samples can disprove a pass even if optional recording was refused.

use super::{Begun, Driver, RunId, Session, proof};
use crate::commands::run::machine::jobs::{
    Failure,
    cache::tree::{Authorization, rust_lookup},
    reports::Packet,
};
use fastgate_run::contract::RustCaseMode;
use fastgate_tree::Digest;
use std::collections::BTreeMap;

impl Session<'_> {
    pub(in crate::commands::run::machine::jobs) fn note_landing_disagreement(&self) {
        self.landing_disagreement
            .store(true, std::sync::atomic::Ordering::Release);
    }

    pub(in crate::commands::run::machine::jobs) fn landing_disagreed(&self) -> bool {
        self.landing_disagreement
            .load(std::sync::atomic::Ordering::Acquire)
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
        let why = format!(
            "the sample for {target} disagreed with its previously verified counts or verdict"
        );
        if let Ok(Some(store)) =
            fastgate_reuse::open_existing_store(driver.home, driver.work.project)
            && store.generation() == sample.generation
            && let Err(error) = store.quarantine(&Digest(sample.weak), &why)
        {
            crate::frame::emit::write_diagnostic(&error);
        }
        if let Some(run) = packet.worker.document["run_id"]
            .as_str()
            .and_then(|run| RunId::new(run).ok())
        {
            self.cancel(&run);
        }
        self.note_landing_disagreement();
        packet.mark_landing_disagreement(why)?;
        Ok(true)
    }

    pub(in crate::commands::run::machine::jobs) fn refuse_hedge(
        &self,
        driver: &Driver<'_, '_, '_>,
        run: &RunId,
        requested: &Authorization,
        cases: &[(fastgate_run::CaseId, fastgate_run::verdict::CaseStatus)],
        retired_cohorts: Option<&BTreeMap<String, [u8; 32]>>,
    ) -> bool {
        let compared = requested.compared_hedges(retired_cohorts);
        let mut failed: Vec<_> = cases
            .iter()
            .filter(|(id, status)| {
                *status == fastgate_run::verdict::CaseStatus::Failed && compared.contains(id)
            })
            .filter_map(|(id, _)| requested.hedge.get(id))
            .collect();
        if failed.is_empty() {
            return false;
        }
        let state = self.state();
        let begun = state
            .begun
            .get(run.as_str())
            .and_then(|entry| entry.as_ref().ok())
            .filter(|begun| begun.weak == requested.weak);
        if requested.subset.mode() == RustCaseMode::RetiredExecutables {
            let Some(begun) = begun else { return false };
            failed = self
                .live_failed_hedges(driver, begun, requested, failed)
                .unwrap_or_default();
            if failed.is_empty() {
                return false;
            }
        }
        if let Some(store) = self.resources.store().filter(|_| begun.is_some()) {
            // Keep the attempt's pending mark open through the refusal.
            let result = store
                .quarantine(&requested.weak, "a hedged Rust case failed")
                .and_then(|_| {
                    failed
                        .into_iter()
                        .try_for_each(|proof| store.refuse(&proof.class.key).map(|_| ()))
                });
            if let Err(why) = result {
                crate::frame::emit::write_diagnostic(&why);
            }
        }
        true
    }
    fn live_failed_hedges<'a>(
        &self,
        driver: &Driver<'_, '_, '_>,
        begun: &Begun<'_>,
        requested: &Authorization,
        claims: Vec<&'a rust_lookup::Omission>,
    ) -> Result<Vec<&'a rust_lookup::Omission>, String> {
        if !proof::recipe_unchanged(driver) {
            return Err("the Rust settings changed while sampling a pass".into());
        }
        let checked = begun.checkout_cut(driver.work.landing_reuse)?;
        self.confirm_cut_recipe(begun)?;
        let before = begun
            .cut_span
            .as_ref()
            .ok_or("the runtime hedge has no prelaunch cut")?;
        rust_lookup::live_claims(&checked, requested, claims, Some(before))
    }
}
