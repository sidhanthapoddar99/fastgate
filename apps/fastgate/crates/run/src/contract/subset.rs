//! The exact inventory and executable identities behind an internal Rust case selection.

use crate::{CaseId, contract::RustCaseMode};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// A known complete target inventory partitioned into cases to run and cases to credit.
/// An all-hit target has no execution job.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Selection")]
pub struct CaseSubset {
    mode: RustCaseMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    hedge: Option<Hedge>,
    inventory: Vec<CaseId>,
    run: Vec<CaseId>,
    executables: BTreeMap<String, [u8; 32]>,
    check_after_failed: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    #[serde(default)]
    mode: RustCaseMode,
    #[serde(default)]
    hedge: Option<Hedge>,
    inventory: Vec<CaseId>,
    run: Vec<CaseId>,
    #[serde(default)]
    executables: BTreeMap<String, [u8; 32]>,
    #[serde(default)]
    check_after_failed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Hedge {
    random_order: Vec<CaseId>,
    oldest_order: Vec<CaseId>,
    cohorts: BTreeMap<String, [u8; 32]>,
}

impl TryFrom<Selection> for CaseSubset {
    type Error = &'static str;

    fn try_from(value: Selection) -> Result<Self, Self::Error> {
        let mut subset =
            Self::new(value.inventory, value.run)?.bind_executables(value.executables)?;
        subset.mode = value.mode;
        subset.check_after_failed = value.check_after_failed;
        if let Some(hedge) = value.hedge {
            subset =
                subset.with_runtime_hedge(hedge.random_order, hedge.oldest_order, hedge.cohorts)?;
        }
        Ok(subset)
    }
}

impl CaseSubset {
    pub fn new(mut inventory: Vec<CaseId>, mut run: Vec<CaseId>) -> Result<Self, &'static str> {
        inventory.sort_unstable();
        run.sort_unstable();
        if run.is_empty() || duplicates(&run) || duplicates(&inventory) {
            return Err("a case subset needs a nonempty, unique run set and unique inventory");
        }
        if !run.iter().all(|id| inventory.binary_search(id).is_ok()) {
            return Err("a runnable case is outside the target inventory");
        }
        Ok(Self {
            mode: RustCaseMode::default(),
            hedge: None,
            inventory,
            run,
            executables: BTreeMap::new(),
            check_after_failed: false,
        })
    }

    /// Bind a prior producer's content identity for each compiled cohort with omitted cases.
    pub fn bind_executables(
        mut self,
        executables: BTreeMap<String, [u8; 32]>,
    ) -> Result<Self, &'static str> {
        if executables.is_empty() {
            self.executables.clear();
            return Ok(self);
        }
        let omitted: std::collections::BTreeSet<_> = self
            .inventory
            .iter()
            .filter(|id| !self.runs(id))
            .map(CaseId::group)
            .collect();
        if executables.len() != omitted.len()
            || !executables
                .keys()
                .all(|key| omitted.contains(&Some(key.as_str())))
        {
            return Err("the Rust executable proofs do not name the omitted case cohorts");
        }
        self.executables = executables;
        Ok(self)
    }

    pub fn with_mode(mut self, mode: RustCaseMode) -> Self {
        self.mode = mode;
        self
    }

    pub fn mode(&self) -> RustCaseMode {
        self.mode
    }

    /// Carry the coordinator's random order and pass-age order through live cohort selection.
    pub fn with_runtime_hedge(
        mut self,
        random_order: Vec<CaseId>,
        oldest_order: Vec<CaseId>,
        cohorts: BTreeMap<String, [u8; 32]>,
    ) -> Result<Self, &'static str> {
        if self.mode != RustCaseMode::RetiredExecutables
            || !Hedge::valid(&random_order, &oldest_order, &cohorts, &self)
        {
            return Err("the runtime hedge must bind one exact ordering of the cached cases");
        }
        self.hedge = Some(Hedge {
            random_order,
            oldest_order,
            cohorts,
        });
        Ok(self)
    }

    /// Compute the hedge on cases whose exact recorded executable cohort still matches.
    pub fn required_runtime_hedges(
        &self,
        current: &BTreeMap<String, [u8; 32]>,
    ) -> Option<Vec<CaseId>> {
        if self.mode != RustCaseMode::RetiredExecutables {
            return None;
        }
        let hedge = self.hedge.as_ref()?;
        let matches = |id: &&CaseId| {
            id.group().is_some_and(|group| {
                current
                    .get(group)
                    .is_some_and(|digest| hedge.cohorts.get(group) == Some(digest))
            })
        };
        let mut eligible = hedge
            .random_order
            .iter()
            .filter(matches)
            .collect::<Vec<_>>();
        eligible.truncate(eligible.len().div_ceil(100));
        if let Some(oldest) = hedge.oldest_order.iter().find(matches)
            && !eligible.contains(&oldest)
        {
            eligible.push(oldest);
        }
        eligible.sort_unstable();
        Some(eligible.into_iter().cloned().collect())
    }

    pub fn inventory(&self) -> &[CaseId] {
        &self.inventory
    }

    pub fn run(&self) -> &[CaseId] {
        &self.run
    }

    pub(crate) fn executable_digests(&self) -> &BTreeMap<String, [u8; 32]> {
        &self.executables
    }

    pub fn runs(&self, case: &CaseId) -> bool {
        self.run.binary_search(case).is_ok()
    }

    /// The worker judged the cases it ran and did not finish proving the omissions.
    pub fn needs_whole_run(&self) -> bool {
        self.check_after_failed
    }

    pub(crate) fn refuse_omissions(&mut self) {
        self.check_after_failed = true;
    }

    /// A fresh producer may add cases to the inventory and to the run set. An added case
    /// must run. Every omission still needs its original binding.
    pub fn permits(&self, applied: &Self) -> bool {
        !self.check_after_failed
            && self.mode == applied.mode
            && (self.mode != RustCaseMode::RetiredExecutables
                || self.inventory == applied.inventory)
            && self
                .inventory
                .iter()
                .all(|case| applied.inventory.binary_search(case).is_ok())
            && applied
                .inventory
                .iter()
                .all(|case| applied.runs(case) || self.inventory.binary_search(case).is_ok())
            && !applied.executables.is_empty()
            && self.run.iter().all(|case| applied.runs(case))
            && applied
                .executables
                .iter()
                .all(|(id, digest)| self.executables.get(id) == Some(digest))
    }

    pub(crate) fn exactly_runs(&self, cases: &[CaseId]) -> bool {
        if self.run.len() != cases.len() {
            return false;
        }
        let mut cases: Vec<_> = cases.iter().collect();
        cases.sort_unstable();
        cases.into_iter().eq(self.run.iter())
    }
}

impl Hedge {
    fn valid(
        random: &[CaseId],
        oldest: &[CaseId],
        cohorts: &BTreeMap<String, [u8; 32]>,
        subset: &CaseSubset,
    ) -> bool {
        let candidates: BTreeSet<_> = random.iter().collect();
        let by_age: BTreeSet<_> = oldest.iter().collect();
        let groups: BTreeSet<_> = random.iter().map(CaseId::group).collect();
        !candidates.is_empty()
            && candidates.len() == random.len()
            && by_age.len() == oldest.len()
            && candidates == by_age
            && random
                .iter()
                .all(|id| subset.inventory.binary_search(id).is_ok())
            && subset
                .inventory
                .iter()
                .filter(|id| !subset.runs(id))
                .all(|id| candidates.contains(id))
            && groups.len() == cohorts.len()
            && !groups.contains(&None)
            && cohorts
                .keys()
                .all(|name| groups.contains(&Some(name.as_str())))
            && subset
                .executables
                .iter()
                .all(|(name, digest)| cohorts.get(name) == Some(digest))
    }
}

fn duplicates(cases: &[CaseId]) -> bool {
    cases.windows(2).any(|pair| pair[0] == pair[1])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_subset_rejects_empty_duplicate_and_forged_selections() {
        let case = |id: &str| CaseId(id.into());
        let a = case("bin a");
        let b = case("bin b");
        assert!(CaseSubset::new(vec![a.clone()], Vec::new()).is_err());
        assert!(CaseSubset::new(vec![a.clone()], vec![b.clone()]).is_err());
        assert!(CaseSubset::new(vec![a.clone(), a.clone()], vec![a.clone()]).is_err());
        assert!(CaseSubset::new(vec![a.clone()], vec![a.clone(), a.clone()]).is_err());
        let subset = CaseSubset::new(vec![b, a.clone()], vec![a.clone()]).unwrap();
        assert_eq!(subset.inventory()[0], a);
        let encoded = serde_json::to_string(&subset).unwrap();
        assert_eq!(
            serde_json::from_str::<CaseSubset>(&encoded).unwrap(),
            subset
        );
    }

    #[test]
    fn a_producer_may_only_add_runs_and_preserve_remaining_bindings() {
        let a = CaseId("old a".into());
        let b = CaseId("changed b".into());
        let c = CaseId("unrelated c".into());
        let inventory = vec![a.clone(), b.clone(), c.clone()];
        let requested = CaseSubset::new(inventory.clone(), vec![a.clone()])
            .unwrap()
            .bind_executables(BTreeMap::from([
                ("changed".into(), [1; 32]),
                ("unrelated".into(), [2; 32]),
            ]))
            .unwrap();
        let applied = CaseSubset::new(inventory.clone(), vec![a, b.clone()])
            .unwrap()
            .bind_executables(BTreeMap::from([("unrelated".into(), [2; 32])]))
            .unwrap();
        assert!(requested.permits(&applied));
        assert!(!applied.permits(&requested));
        let unbound = CaseSubset::new(inventory, vec![b, c]).unwrap();
        assert!(!requested.permits(&unbound));
        let changed = applied
            .bind_executables(BTreeMap::from([("unrelated".into(), [3; 32])]))
            .unwrap();
        assert!(!requested.permits(&changed));
    }
}
