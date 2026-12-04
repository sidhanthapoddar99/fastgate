//! Bookend the exact Rust subset attempt with live cuts and compare runtime revisions.

use super::{Begun, Driver, Prepared, RunId, Session, proof, recipe};
use crate::commands::run::machine::jobs::cache::tree::{Authorization, rust_lookup};
use fastgate_run::contract::{CaseSubset, RustCaseMode};
use std::collections::BTreeMap;

enum Phase<'a> {
    Approval,
    Retired(&'a CaseSubset),
}

impl Begun<'_> {
    pub(super) fn checkout_cut(&self, landing: bool) -> Result<fastgate_reuse::CheckedCut, String> {
        let Prepared::Rust(prepared) = &self.prepared else {
            return Err("the begun attempt has no Rust recipe".into());
        };
        let expiry = (rust_lookup::expiry(landing)?, landing);
        let facts = |unit: fastgate_reuse::CutUnit| {
            (recipe::rust::class_weak(self.weak, unit.shape) == unit.weak).then(recipe::rust::facts)
        };
        let checked = match prepared.mode {
            RustCaseMode::TracedProducer => {
                self.attempt
                    .validate_rust_cut(&prepared.roots, expiry, 1, facts)
            }
            RustCaseMode::RetiredExecutables => {
                self.attempt
                    .validate_runtime_rust_cut(&prepared.roots, expiry, 1, facts)
            }
        };
        checked
            .map_err(|why| why.cause)?
            .ok_or("the Rust case tree changed after the subset was planned".into())
    }
}

impl Session<'_> {
    pub(in crate::commands::run::machine::jobs) fn approve_cut(
        &self,
        driver: &Driver<'_, '_, '_>,
        run: &RunId,
        requested: &Authorization,
    ) -> Result<(), String> {
        self.check_cut(driver, run, requested, Phase::Approval)
    }

    pub(in crate::commands::run::machine::jobs) fn verify_cut(
        &self,
        driver: &Driver<'_, '_, '_>,
        run: &RunId,
        requested: &Authorization,
        applied: &fastgate_run::contract::CaseSubset,
    ) -> Result<(), String> {
        self.check_cut(driver, run, requested, Phase::Retired(applied))
    }

    fn check_cut(
        &self,
        driver: &Driver<'_, '_, '_>,
        run: &RunId,
        requested: &Authorization,
        phase: Phase<'_>,
    ) -> Result<(), String> {
        let applied = match phase {
            Phase::Approval => &requested.subset,
            Phase::Retired(applied) => applied,
        };
        if !proof::recipe_unchanged(driver) {
            return Err("the Rust settings changed after the subset was planned".into());
        }
        let mut state = self.state();
        let begun = state
            .begun
            .get_mut(run.as_str())
            .and_then(|entry| entry.as_mut().ok())
            .filter(|entry| entry.weak == requested.weak)
            .ok_or("the Rust subset has no matching begun attempt")?;
        let Prepared::Rust(prepared) = &begun.prepared else {
            return Err("the begun attempt has no Rust recipe".into());
        };
        if prepared.mode != requested.subset.mode() || prepared.mode != applied.mode() {
            return Err("the Rust subset changed its proof mode".into());
        }
        let checked = begun.checkout_cut(driver.work.landing_reuse)?;
        let runtime = prepared.mode == RustCaseMode::RetiredExecutables;
        let before = if runtime && matches!(phase, Phase::Retired(_)) {
            Some(
                begun
                    .cut_span
                    .as_ref()
                    .ok_or("the runtime subset has no prelaunch cut")?,
            )
        } else {
            None
        };
        if !rust_lookup::omissions_still_pass(&checked, begun.weak, applied, requested, before)? {
            return Err("an omitted Rust case no longer has its verified pass".into());
        }
        if driver.work.landing_reuse || runtime {
            self.confirm_cut_recipe(begun)?;
        }
        match phase {
            Phase::Approval if runtime => {
                begun.cut_span = Some(
                    checked
                        .runtime_revisions()
                        .cloned()
                        .ok_or("the runtime prelaunch cut has no revisions")?,
                );
            }
            Phase::Approval => {}
            Phase::Retired(_) => {
                begun.cut_passes = inherit_cases(&checked, requested, applied).unwrap_or_default();
            }
        }
        Ok(())
    }

    pub(super) fn confirm_cut_recipe(&self, begun: &Begun<'_>) -> Result<(), String> {
        self.resources
            .store()
            .ok_or("the Rust test tree store is unavailable")?
            .confirm_target_weak(&begun.target, begun.prepared.recipe(), begun.weak)
            .map_err(|why| why.cause)
    }
}

fn inherit_cases(
    checked: &fastgate_reuse::CheckedCut,
    requested: &Authorization,
    applied: &fastgate_run::contract::CaseSubset,
) -> Option<BTreeMap<fastgate_cut::CaseId, fastgate_reuse::CutCaseDraft>> {
    let mut cases = checked
        .target()
        .ok()?
        .draft()
        .ok()?
        .cases
        .into_iter()
        .map(|case| (case.id, case))
        .collect::<BTreeMap<_, _>>();
    applied
        .inventory()
        .iter()
        .filter(|case| !applied.runs(case))
        .map(|case| {
            let proof = requested.omissions.get(case)?;
            Some((proof.id, cases.remove(&proof.id)?))
        })
        .collect()
}
