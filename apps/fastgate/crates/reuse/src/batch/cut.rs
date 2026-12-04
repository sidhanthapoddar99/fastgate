//! Validate a test column against the same live questions and mark cuts as an ordinary pass.

mod claims;
mod producer;

use super::{BatchTiming, live, plan::Plan};
use crate::{CutSeal, CutTarget, CutUnit, attempt::not_stored};
use fastgate_cut::{Asked, CaseId, Expiry, Marks};
use fastgate_diag::Result;
use fastgate_passes::{Attempt as Pending, Checkout, MarkCut, Store};
use fastgate_tree::{Digest, Facts, Fold};
use fastgate_walk::Roots;
pub(crate) use producer::CutKind;
pub use producer::validate_rust_cut;
use std::collections::{BTreeMap, BTreeSet};

/// Exact changed labels and case marks, for use only with this authenticated target index.
pub struct CheckedCut {
    seal: CutSeal,
    weak: Digest,
    origin: Option<String>,
    pub changed: Vec<u32>,
    pub marks: Marks,
}

impl CheckedCut {
    pub fn weak(&self) -> Digest {
        self.weak
    }

    /// A durable class-run receipt suitable as provenance when every case is credited.
    pub fn origin(&self) -> Option<&str> {
        self.origin.as_deref()
    }

    pub fn target(&self) -> Result<CutTarget<'_>> {
        self.seal
            .target(&self.weak)?
            .ok_or_else(|| not_stored("missing a checked test column"))
    }
}

/// Validates the sealed case proof with the checkout lock held. The caller supplies current
/// non-file inputs only for class recipes it can bind to this target, shape, and producer evidence.
pub fn validate_cut(
    store: &Store,
    checkout: &Checkout,
    roots: &Roots,
    weak: Digest,
    expiry: Expiry,
    workers: usize,
    facts: impl FnMut(CutUnit) -> Option<Facts>,
) -> Result<Option<CheckedCut>> {
    validate(
        store,
        checkout,
        roots,
        (TargetMark::Settled(weak), CutKind::Generic),
        expiry,
        workers,
        facts,
    )
}

pub(crate) fn validate_own_cut(
    store: &Store,
    checkout: &Checkout,
    roots: &Roots,
    (attempt, kind): (&Pending<'_>, CutKind),
    expiry: Expiry,
    workers: usize,
    facts: impl FnMut(CutUnit) -> Option<Facts>,
) -> Result<Option<CheckedCut>> {
    validate(
        store,
        checkout,
        roots,
        (TargetMark::Owned(attempt), kind),
        expiry,
        workers,
        facts,
    )
}

fn validate(
    store: &Store,
    checkout: &Checkout,
    roots: &Roots,
    (mark, kind): (TargetMark<'_, '_>, CutKind),
    expiry: Expiry,
    workers: usize,
    facts: impl FnMut(CutUnit) -> Option<Facts>,
) -> Result<Option<CheckedCut>> {
    if roots.checkout() != checkout.path() || !checkout.exists().map_err(not_stored)? {
        return Ok(None);
    }
    let weak = mark.weak();
    let target_before = store.cut(&[weak], &[])?;
    if !mark.admits(&target_before, &target_before) {
        return Ok(None);
    }
    let Some(seal) = CutSeal::read(store, checkout)? else {
        return Ok(None);
    };
    let Some(target) = seal.target(&weak)? else {
        return Ok(None);
    };
    let Some(assessment) = Questions::collect(&target, kind) else {
        return Ok(None);
    };
    let validation = Validation {
        store,
        checkout,
        target: &target,
        questions: &assessment,
        mark,
    };
    let Some(assessment) = validation.check(roots, expiry, workers, facts, &target_before)? else {
        return Ok(None);
    };
    Ok(Some(CheckedCut {
        seal,
        weak,
        origin: assessment.origin,
        changed: assessment.changed,
        marks: assessment.marks,
    }))
}

#[derive(Clone, Copy)]
enum TargetMark<'a, 's> {
    Settled(Digest),
    Owned(&'a Pending<'s>),
}

impl TargetMark<'_, '_> {
    fn weak(self) -> Digest {
        match self {
            Self::Settled(weak) => weak,
            Self::Owned(attempt) => *attempt.weak(),
        }
    }

    fn admits(self, before: &MarkCut, after: &MarkCut) -> bool {
        match self {
            Self::Settled(weak) => before.admits_recipe(after, &weak).is_ok(),
            Self::Owned(attempt) => before.admits_own_attempt(after, attempt).is_ok(),
        }
    }
}

struct Questions {
    /// One shape can serve several answer folds, each with its own global posting IDs.
    shapes: BTreeMap<Digest, BTreeMap<CutUnit, Vec<Posting>>>,
    classes: BTreeMap<u32, Class>,
    producer: Option<producer::Common>,
}

struct Posting {
    global: u32,
    ordinal: usize,
}

struct Class {
    unit: CutUnit,
    first: u16,
    cases: Vec<(CaseId, Option<u64>)>,
}

impl Questions {
    fn collect(target: &CutTarget<'_>, kind: CutKind) -> Option<Self> {
        let producer = match kind {
            CutKind::Generic => None,
            CutKind::Rust => Some(producer::Common::read(target)?),
        };
        let mut shapes = BTreeMap::<_, BTreeMap<_, Vec<_>>>::new();
        for global in target.labels() {
            let label = target.label(global)?;
            shapes
                .entry(label.unit.shape)
                .or_default()
                .entry(label.unit)
                .or_default()
                .push(Posting {
                    global,
                    ordinal: label.ordinal as usize,
                });
        }
        let index = target.index();
        let mut classes: BTreeMap<_, Class> = BTreeMap::new();
        for pos in 0..index.cases() {
            let row = index.class(pos)?;
            let class = match classes.entry(row) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => entry.insert(Class {
                    unit: target.unit(row)?,
                    first: u16::try_from(pos).ok()?,
                    cases: Vec::new(),
                }),
            };
            class.cases.push((index.id(pos)?, index.pass(pos)));
        }
        Some(Self {
            shapes,
            classes,
            producer,
        })
    }

    fn recipes(&self, target: Digest) -> Vec<Digest> {
        self.classes
            .values()
            .map(|class| class.unit.weak)
            .chain(self.producer.iter().map(|producer| producer.unit.weak))
            .chain([target])
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    fn shapes(&self) -> impl Iterator<Item = Digest> + '_ {
        self.shapes
            .keys()
            .copied()
            .chain(self.classes.values().map(|class| class.unit.shape))
    }

    fn covers(&self, target: &CutTarget<'_>, class: &Class, labels: usize) -> bool {
        self.shapes
            .get(&class.unit.shape)
            .and_then(|units| units.get(&class.unit))
            .is_some_and(|postings| {
                postings
                    .iter()
                    .filter(|posting| {
                        posting.ordinal < labels
                            && match target.index().asked(posting.global) {
                                Asked::Every => true,
                                Asked::Cases(cases) => cases.contains(class.first),
                                Asked::Not => false,
                            }
                    })
                    .count()
                    == labels
            })
    }
}

struct Validation<'a, 's, 'm> {
    store: &'a Store,
    checkout: &'a Checkout,
    target: &'a CutTarget<'s>,
    questions: &'a Questions,
    mark: TargetMark<'a, 'm>,
}

struct Assessment {
    changed: Vec<u32>,
    marks: Marks,
    origin: Option<String>,
}

impl Validation<'_, '_, '_> {
    fn check(
        &self,
        roots: &Roots,
        expiry: Expiry,
        workers: usize,
        mut facts: impl FnMut(CutUnit) -> Option<Facts>,
        target_before: &MarkCut,
    ) -> Result<Option<Assessment>> {
        let recipes = self.questions.recipes(self.mark.weak());
        let producer_keys = self.questions.producer.as_ref().map(|p| p.unit.key);
        let before = self.store.cut(&recipes, producer_keys.as_slice())?;
        let segments = self.store.segments()?;
        let Some(plan) = Plan::exact(&segments, self.questions.shapes()) else {
            return Ok(None);
        };
        let Some(changed) = self.changed(roots, &plan, workers) else {
            return Ok(None);
        };
        let Some(passes) = self.verified_passes(&segments, &plan, &mut facts)? else {
            return Ok(None);
        };
        let after = self.store.cut(&recipes, &passes.keys())?;
        if !self.mark.admits(target_before, &after)
            || !passes.admits_producer(&expiry, &before, &after)
        {
            return Ok(None);
        }
        let marks = self.marks(expiry, &passes.cases, &before, &after);
        let origin = passes.origin();
        Ok(Some(Assessment {
            changed,
            marks,
            origin,
        }))
    }

    fn changed(&self, roots: &Roots, plan: &Plan, workers: usize) -> Option<Vec<u32>> {
        let inputs = live::validate(
            self.checkout,
            roots,
            plan,
            workers,
            &mut BatchTiming::default(),
        );
        let mut changed = Vec::new();
        for (shape, units) in &self.questions.shapes {
            let candidate = plan.exact_shape(shape)?;
            let mut fold = Fold::portable(&candidate.shape);
            let current = candidate
                .shape
                .labels()
                .zip(&candidate.questions)
                .map(|(id, &question)| {
                    let ask = candidate.shape.ask(id);
                    inputs[question]
                        .as_ref()
                        .ok()
                        .and_then(|input| input.answer(ask).ok())
                        .and_then(|answer| fold.answer(id, &answer).ok())
                        .and_then(|()| fold.label_digest(id))
                })
                .collect::<Vec<_>>();
            for posting in units.values().flatten() {
                let saved = self.target.portable_answer(posting.global)?;
                if *current.get(posting.ordinal)? != Some(saved) {
                    changed.push(posting.global);
                }
            }
        }
        changed.sort_unstable();
        Some(changed)
    }
}
