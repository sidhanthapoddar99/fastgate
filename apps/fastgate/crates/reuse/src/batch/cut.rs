//! Validate a test column against the same live questions and mark cuts as an ordinary pass.

mod claims;
mod producer;
mod runtime;

pub use runtime::RuntimeRevisions;

use super::{
    BatchTiming, live,
    plan::{Candidate, Plan},
};
use crate::{CutLabel, CutSeal, CutTarget, CutUnit, attempt::not_stored};
use fastgate_answer::Stamp;
use fastgate_cut::{Asked, CaseId, Expiry, Marks};
use fastgate_diag::Result;
use fastgate_passes::{Attempt as Pending, Checkout, MarkCut, Store};
use fastgate_tree::{Digest, Facts, Fold};
use fastgate_walk::Roots;
pub(crate) use producer::CutKind;
pub use producer::{validate_landing_rust_cut, validate_runtime_rust_cut, validate_rust_cut};
use std::collections::{BTreeMap, BTreeSet};

/// Exact changed labels and case marks, for use only with this authenticated target index.
pub struct CheckedCut {
    seal: CutSeal,
    weak: Digest,
    origin: Option<String>,
    rebuild: Option<RebuildSnapshot>,
    runtime: Option<RuntimeRevisions>,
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

    /// Twice-confirmed live answers for all marked producer questions. A missing answer, or
    /// anything other than a regular file at any of those labels, leaves no snapshot.
    pub fn rebuild_answers(&self) -> Option<&RebuildSnapshot> {
        self.rebuild.as_ref()
    }

    /// Twice-confirmed revisions for every question of each eligible runtime class.
    pub fn runtime_revisions(&self) -> Option<&RuntimeRevisions> {
        self.runtime.as_ref()
    }
}

/// Current rebuild inputs, keyed by their exact saved producer fold and local label ordinals.
pub type RebuildSnapshot = BTreeMap<CutLabel, RebuildAnswer>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RebuildAnswer {
    answer: (Digest, bool),
    stamp: Stamp,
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
        kind,
    };
    let Some(assessment) = validation.check(roots, expiry, workers, facts, &target_before)? else {
        return Ok(None);
    };
    Ok(Some(CheckedCut {
        seal,
        weak,
        origin: assessment.origin,
        changed: assessment.changes.labels,
        rebuild: assessment.changes.rebuild,
        runtime: assessment.changes.runtime,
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
            CutKind::Rust | CutKind::LandingRust => Some(producer::Common::read(target)?),
            CutKind::RuntimeRust { .. } => {
                if !target.is_runtime_only() {
                    return None;
                }
                None
            }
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
    kind: CutKind,
}

struct Assessment {
    changes: Changes,
    marks: Marks,
    origin: Option<String>,
}

struct Changes {
    labels: Vec<u32>,
    rebuild: Option<RebuildSnapshot>,
    runtime: Option<RuntimeRevisions>,
}

impl Changes {
    fn observe_rebuild(
        &mut self,
        label: CutLabel,
        answer: Option<(Digest, bool)>,
        stamp: Option<Stamp>,
    ) {
        let Some((answer, stamp)) = answer.zip(stamp) else {
            self.rebuild = None;
            return;
        };
        if let Some(rebuild) = &mut self.rebuild {
            rebuild.insert(label, RebuildAnswer { answer, stamp });
        }
    }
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
        let Some(changes) = self.changed(roots, &plan, workers) else {
            return Ok(None);
        };
        let Some(passes) =
            self.verified_passes(&segments, &plan, changes.runtime.as_ref(), &mut facts)?
        else {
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
            changes,
            marks,
            origin,
        }))
    }

    fn changed(&self, roots: &Roots, plan: &Plan, workers: usize) -> Option<Changes> {
        let runtime = matches!(self.kind, CutKind::RuntimeRust { .. });
        let inputs = live::validate(
            self.checkout,
            roots,
            plan,
            live::Mode {
                workers,
                landing: self.kind.is_landing(),
                runtime_revisions: runtime,
            },
            &self.target.memo(),
            &mut BatchTiming::default(),
        );
        // Runtime classes without reliable per-input revisions are refused below.
        if !runtime
            && self.kind.is_landing()
            && inputs
                .iter()
                .flatten()
                .any(live::Observation::operational_mount)
        {
            return None;
        }
        let mut changes = Changes {
            labels: Vec::new(),
            rebuild: (!runtime).then(RebuildSnapshot::new),
            runtime: runtime.then(RuntimeRevisions::new),
        };
        for (shape, units) in &self.questions.shapes {
            let candidate = plan.exact_shape(shape)?;
            if let Some(revisions) = &mut changes.runtime {
                runtime::collect(revisions, candidate, units, &inputs);
            }
            let current = live_labels(candidate, &inputs);
            for posting in units.values().flatten() {
                let saved = self.target.portable_answer(posting.global)?;
                let answer = *current.get(posting.ordinal)?;
                if answer != Some(saved) {
                    changes.labels.push(posting.global);
                }
                if self.target.is_rebuild(posting.global) {
                    let input = &inputs[candidate.questions[posting.ordinal]];
                    let stamp = input.as_ref().ok().and_then(live::Observation::file_stamp);
                    changes.observe_rebuild(self.target.label(posting.global)?, answer, stamp);
                }
            }
        }
        changes.labels.sort_unstable();
        Some(changes)
    }
}

fn live_labels(
    candidate: &Candidate,
    inputs: &[std::result::Result<live::Observation, live::Failure>],
) -> Vec<Option<(Digest, bool)>> {
    let mut fold = Fold::portable(&candidate.shape);
    candidate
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
        .collect()
}
