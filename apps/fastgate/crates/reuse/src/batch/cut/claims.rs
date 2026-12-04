//! Verify the historical class keys and both cuts of their refusal and attempt marks.

use super::{RuntimeRevisions, Validation, producer::Common};
use crate::batch::plan::Plan;
use crate::{CutUnit, checkout_digest, checkout_facts};
use fastgate_cut::{CaseSet, Expiry, Marks};
use fastgate_diag::Result;
use fastgate_passes::{Checkout, Found, MarkCut, Segments, Store};
use fastgate_tree::{Digest, Facts, Fold, Projection, pass_digest};
use std::collections::BTreeMap;

impl Validation<'_, '_, '_> {
    pub(super) fn verified_passes(
        &self,
        segments: &Segments<'_>,
        plan: &Plan,
        revisions: Option<&RuntimeRevisions>,
        facts: &mut impl FnMut(CutUnit) -> Option<Facts>,
    ) -> Result<Option<ProvedPasses>> {
        let producer = match &self.questions.producer {
            Some(common) => {
                let Some(pass) = self.producer_pass(segments, plan, common, facts)? else {
                    return Ok(None);
                };
                Some((common.unit.weak, pass))
            }
            None => None,
        };
        let cases = self.class_passes(segments, plan, revisions, facts)?;
        Ok(Some(ProvedPasses { producer, cases }))
    }

    fn producer_pass(
        &self,
        segments: &Segments<'_>,
        plan: &Plan,
        common: &Common,
        facts: &mut impl FnMut(CutUnit) -> Option<Facts>,
    ) -> Result<Option<ClassPass>> {
        let Some(candidate) = plan.exact_shape(&common.unit.shape) else {
            return Ok(None);
        };
        if candidate.shape.label_count() != common.labels {
            return Ok(None);
        }
        let Some(facts) = facts(common.unit) else {
            return Ok(None);
        };
        self.exact_pass(segments, common.row, common.unit, &candidate.shape, &facts)
    }

    fn class_passes(
        &self,
        segments: &Segments<'_>,
        plan: &Plan,
        revisions: Option<&RuntimeRevisions>,
        facts: &mut impl FnMut(CutUnit) -> Option<Facts>,
    ) -> Result<BTreeMap<u32, ClassPass>> {
        let mut passes = BTreeMap::new();
        for (&row, class) in &self.questions.classes {
            if revisions.is_some_and(|revisions| !revisions.contains_key(&class.unit)) {
                continue;
            }
            let Some(candidate) = plan.exact_shape(&class.unit.shape) else {
                continue;
            };
            if !self
                .questions
                .covers(self.target, class, candidate.shape.label_count())
            {
                continue;
            }
            let Some(facts) = facts(class.unit) else {
                continue;
            };
            if let Some(pass) =
                self.exact_pass(segments, row, class.unit, &candidate.shape, &facts)?
            {
                passes.insert(row, pass);
            }
        }
        Ok(passes)
    }

    fn exact_pass(
        &self,
        segments: &Segments<'_>,
        row: u32,
        class: CutUnit,
        shape: &fastgate_tree::Shape,
        facts: &Facts,
    ) -> Result<Option<ClassPass>> {
        let Some((saved, mut fold)) = self.target.restore(row, shape) else {
            return Ok(None);
        };
        let Some(keys) = keys_for(self.store, self.checkout, class.weak, facts, &mut fold) else {
            return Ok(None);
        };
        // A Rust column carries its own case hedge. Its passes must come from this checkout.
        let checkout_bound = self.kind.checkout_bound();
        let bound = (saved, class.key);
        if (checkout_bound && keys[1] != bound) || !keys.contains(&bound) {
            return Ok(None);
        }
        let Found::Pass(hit) = segments.pass(&class.key)? else {
            return Ok(None);
        };
        let record = hit.record;
        if record.key != class.key
            || record.weak != class.weak
            || record.counts.passed == 0
            || record.shape != class.shape
            || record.answers != saved
            || record.lane.projection() != Projection::Portable
            || (self.kind.is_landing() && crate::landing_pass(&record, &record.lane).is_err())
            || (checkout_bound && record.producer_checkout != Some(checkout_digest(self.checkout)))
        {
            return Ok(None);
        }
        let coverage = segments.coverage(&record.coverage)?;
        Ok(coverage
            .filter(|coverage| coverage.check(shape).is_ok())
            .map(|_| ClassPass {
                keys: keys.map(|(_, key)| key),
                time: record.finished_ms / 1000,
                run: record.run,
            }))
    }

    pub(super) fn marks(
        &self,
        expiry: Expiry,
        passes: &BTreeMap<u32, ClassPass>,
        before: &MarkCut,
        after: &MarkCut,
    ) -> Marks {
        let mut marks = Marks::new(expiry);
        let mut refused = Vec::new();
        let mut pending = Vec::new();
        for (row, class) in &self.questions.classes {
            if before.admits_recipe(after, &class.unit.weak).is_err() {
                pending.extend(class.cases.iter().map(|&(id, _)| id));
                continue;
            }
            let pass = passes.get(row).filter(|pass| {
                pass.keys
                    .iter()
                    .all(|key| before.admits(after, &class.unit.weak, key).is_ok())
            });
            refused.extend(class.cases.iter().filter_map(|&(id, time)| {
                (!pass.is_some_and(|pass| time.is_some_and(|time| time <= pass.time))).then_some(id)
            }));
        }
        marks.refused = CaseSet::new(refused);
        marks.pending = CaseSet::new(pending);
        marks
    }
}

pub(super) struct ClassPass {
    pub(super) keys: [Digest; 2],
    pub(super) time: u64,
    pub(super) run: String,
}

pub(super) struct ProvedPasses {
    producer: Option<(Digest, ClassPass)>,
    pub(super) cases: BTreeMap<u32, ClassPass>,
}

impl ProvedPasses {
    pub(super) fn keys(&self) -> Vec<Digest> {
        self.cases
            .values()
            .chain(self.producer.iter().map(|(_, pass)| pass))
            .flat_map(|pass| pass.keys)
            .collect()
    }

    pub(super) fn admits_producer(
        &self,
        expiry: &Expiry,
        before: &MarkCut,
        after: &MarkCut,
    ) -> bool {
        self.producer.as_ref().is_none_or(|(weak, pass)| {
            expiry
                .now
                .checked_sub(pass.time)
                .is_some_and(|age| age < expiry.keep)
                && pass
                    .keys
                    .iter()
                    .all(|key| before.admits(after, weak, key).is_ok())
        })
    }

    pub(super) fn origin(self) -> Option<String> {
        let pass = match self.producer {
            Some((_, producer)) => Some(producer),
            None => self.cases.into_values().max_by_key(|pass| pass.time),
        };
        pass.map(|pass| pass.run)
    }
}

fn keys_for(
    store: &Store,
    checkout: &Checkout,
    weak: Digest,
    facts: &Facts,
    fold: &mut Fold<'_>,
) -> Option<[(Digest, Digest); 2]> {
    let bound = checkout_facts(facts, checkout).ok()?;
    Some(
        [fold.root(facts).ok()?, fold.root(&bound).ok()?]
            .map(|root| (root, store.strong_key(&pass_digest(&weak, &root)))),
    )
}
