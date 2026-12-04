//! Match the selected cases to the live proof supplied by their exact retired job.

use super::{
    CaseId, CaseSubset, CheckedCut, CutUnit, Digest, NoRelook, Opaque, RebuildSnapshot,
    RustCaseMode, decision, impossible, omission,
};
use fastgate_reuse::RuntimeRevisions;
use std::collections::{BTreeMap, BTreeSet};

pub(in crate::commands::run::machine::jobs) struct Authorization {
    pub weak: Digest,
    pub subset: CaseSubset,
    pub hedge: BTreeMap<CaseId, Omission>,
    pub omissions: BTreeMap<CaseId, Omission>,
    pub(super) rebuild: Option<RebuildSnapshot>,
}

impl Authorization {
    /// A runtime hedge is sampled only from the cohorts the retired job actually matched.
    pub(in crate::commands::run::machine::jobs) fn compared_hedges(
        &self,
        retired_cohorts: Option<&BTreeMap<String, [u8; 32]>>,
    ) -> BTreeSet<CaseId> {
        match self.subset.mode() {
            RustCaseMode::TracedProducer => self.hedge.keys().cloned().collect(),
            RustCaseMode::RetiredExecutables => retired_cohorts
                .and_then(|cohorts| self.subset.required_runtime_hedges(cohorts))
                .unwrap_or_default()
                .into_iter()
                .collect(),
        }
    }

    /// The retired job must still attest to every omitted runtime case's exact cohort.
    pub(in crate::commands::run::machine::jobs) fn retired_omissions_match(
        &self,
        applied: &CaseSubset,
        cohorts: &BTreeMap<String, [u8; 32]>,
    ) -> bool {
        let mode = RustCaseMode::RetiredExecutables;
        self.subset.mode() == mode
            && applied.mode() == mode
            && self
                .subset
                .required_runtime_hedges(cohorts)
                .is_some_and(|hedges| hedges.iter().all(|case| applied.runs(case)))
            && applied
                .inventory()
                .iter()
                .filter(|case| !applied.runs(case))
                .all(|case| {
                    case.group()
                        .and_then(|group| cohorts.get(group))
                        .zip(self.omissions.get(case))
                        .is_some_and(|(digest, proof)| digest == proof.cohort.as_bytes())
                })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::commands::run::machine::jobs) struct Omission {
    pub id: Opaque,
    pub class: CutUnit,
    pub cohort: Digest,
    pub pass: u64,
}

/// Verifies exactly the still-omitted cases of the applied job against the final live cut.
pub(in crate::commands::run::machine::jobs::cache::tree) fn omissions_still_pass(
    checked: &CheckedCut,
    expected: Digest,
    applied: &CaseSubset,
    requested: &Authorization,
    before: Option<&RuntimeRevisions>,
) -> Result<bool, String> {
    if checked.weak() != expected || applied.mode() != requested.subset.mode() {
        return Ok(false);
    }
    let claims = applied
        .inventory()
        .iter()
        .filter(|case| !applied.runs(case))
        .map(|case| requested.omissions.get(case))
        .collect::<Option<Vec<_>>>();
    let Some(claims) = claims.filter(|claims| !claims.is_empty()) else {
        return Ok(false);
    };
    let count = claims.len();
    Ok(live_claims(checked, requested, claims, before)?.len() == count)
}

pub(in crate::commands::run::machine::jobs::cache::tree) fn live_claims<'a>(
    checked: &CheckedCut,
    requested: &Authorization,
    claims: Vec<&'a Omission>,
    before: Option<&RuntimeRevisions>,
) -> Result<Vec<&'a Omission>, String> {
    if checked.weak() != requested.weak || checked.rebuild_answers() != requested.rebuild.as_ref() {
        return Ok(Vec::new());
    }
    let column = checked.target().map_err(|why| why.cause)?;
    let decision = decision(&column, checked, None)?
        .decide(&mut NoRelook)
        .map_err(impossible)?;
    Ok(claims
        .into_iter()
        .filter(|proof| {
            if let Some(before) = before
                && !same_revision(checked, before, &proof.class)
            {
                return false;
            }
            column.index().find(&proof.id).is_some_and(|position| {
                decision.cut().has(position)
                    && omission(&column, position, proof.id).as_ref() == Some(proof)
            })
        })
        .collect())
}

fn same_revision(checked: &CheckedCut, before: &RuntimeRevisions, class: &CutUnit) -> bool {
    before
        .get(class)
        .zip(
            checked
                .runtime_revisions()
                .and_then(|after| after.get(class)),
        )
        .is_some_and(|(before, after)| before == after)
}
