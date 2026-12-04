//! Choose the hedge after the worker has matched the rebuilt binary cohorts.

use super::{Assessed, Opaque, Selection, is_doc, partition};
use fastgate_cut::{Plan, Random};
use fastgate_reuse::CutTarget;
use fastgate_run::{CaseId, contract::RustCaseMode};
use fastgate_tree::Digest;
use std::collections::BTreeMap;

pub(super) fn plan(
    weak: Digest,
    column: &CutTarget<'_>,
    before_sample: &Plan<'_>,
    names: &BTreeMap<Opaque, CaseId>,
    random: &mut impl Random,
) -> Option<Assessed> {
    let mode = RustCaseMode::RetiredExecutables;
    let mut selection = partition(column, before_sample, names, mode)?;
    let mut random_order: Vec<_> = selection.hedge.keys().cloned().collect();
    if random_order.is_empty() {
        return None;
    }
    let mut oldest_order = random_order.clone();
    oldest_order.sort_unstable_by(|left, right| {
        selection.hedge[left]
            .pass
            .cmp(&selection.hedge[right].pass)
            .then_with(|| left.cmp(right))
    });
    fastgate_cut::shuffle(&mut random_order, random);
    let hedge_cohorts = selection.bindings.clone();

    if !selection.run.iter().any(|case| !is_doc(case)) {
        selection.run_baseline(random_order.first()?.clone())?;
    }
    let mut authorization = selection.finish(weak, mode, None)?;
    authorization.subset = authorization
        .subset
        .with_runtime_hedge(random_order, oldest_order, hedge_cohorts)
        .ok()?;
    Some(Assessed::Subset(authorization))
}

impl Selection {
    fn run_baseline(&mut self, case: CaseId) -> Option<()> {
        let group = case.group()?;
        self.omissions.remove(&case)?;
        if !self
            .omissions
            .keys()
            .any(|other| other.group() == Some(group))
        {
            self.bindings.remove(group)?;
        }
        self.run.push(case);
        Some(())
    }
}
