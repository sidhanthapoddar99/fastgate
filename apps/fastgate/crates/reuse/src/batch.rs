//! Read-only validation. All units that hit share the cut between pass A and pass B.

mod cut;
mod live;
mod plan;
#[cfg(test)]
mod tests;
mod verify;

pub use cut::{
    CheckedCut, RebuildAnswer, RebuildSnapshot, RuntimeRevisions, validate_cut,
    validate_landing_rust_cut, validate_runtime_rust_cut, validate_rust_cut,
};
pub(crate) use cut::{CutKind, validate_own_cut};

use crate::{checkout_digest, seal::SealState};
use fastgate_answer::{Moment, Stamp};
use fastgate_passes::{Checkout, MarkCut, Store};
use fastgate_tree::{Answer, Coverage, Digest, Facts, Lane, PassRecord, Shape};
use fastgate_walk::Roots;
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The caller's recipe key and current non-file inputs for one unit.
pub struct Unit<'a> {
    /// For test targets, the W derived using [`Store::weak_for_target`].
    pub weak: Digest,
    pub facts: &'a Facts,
}

#[derive(Debug)]
pub enum Lookup {
    Hit(Box<Hit>),
    Miss(Miss),
}

#[derive(Debug)]
pub struct Hit {
    pub record: PassRecord,
    pub coverage: Coverage,
    /// The producer authenticated by the pass record, relative to the checkout being validated.
    pub producer_checkout: ProducerCheckout,
    pub needs_cross_hedge: bool,
    pub landing_calibrated: bool,
    pub generation: u64,
    /// The lane the record and this validation can jointly support.
    pub lane: Lane,
    pub validate_time: Duration,
    /// Nodes folded after restoring any matching seal.
    pub rehashed_nodes: usize,
    /// The live inputs retained only by `validate_cargo_inputs`.
    pub inputs: Option<Box<CheckedInputs>>,
}

#[derive(Debug)]
pub struct CheckedInputs {
    pub(crate) shape: Shape,
    pub(crate) answers: Vec<Answer>,
    pub(crate) stamps: Vec<Option<Stamp>>,
    pub(crate) checkout_bound: bool,
    pub(crate) lane: Lane,
    pub(crate) checkout: Digest,
    pub(crate) proof: Option<ImportedProof>,
}

#[derive(Clone, Debug)]
pub(crate) struct ImportedProof {
    pub weak: Digest,
    pub keys: Arc<[Digest]>,
    pub cut: Arc<MarkCut>,
    pub started: Moment,
}

impl CheckedInputs {
    pub fn shape(&self) -> &Shape {
        &self.shape
    }

    /// Exact answers in the shape's label order.
    pub fn answers(&self) -> &[Answer] {
        &self.answers
    }

    /// Full stamps confirmed in both passes, in the shape's label order. Projected and
    /// absent answers carry no full stamp.
    pub fn stamps(&self) -> &[Option<Stamp>] {
        &self.stamps
    }

    /// Whether the admitted key used the validator's extra checkout binding.
    pub fn checkout_bound(&self) -> bool {
        self.checkout_bound
    }

    pub fn lane(&self) -> &Lane {
        &self.lane
    }

    pub(crate) fn publication_proof(&self) -> fastgate_diag::Result<ImportedProof> {
        self.proof
            .clone()
            .ok_or_else(|| crate::attempt::not_stored("Cargo input proof was not admitted"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProducerCheckout {
    Same,
    Other,
    /// The pass predates producer provenance.
    Unknown,
}

impl ProducerCheckout {
    fn classify(producer: Option<Digest>, current: Digest) -> Self {
        match producer {
            Some(producer) if producer == current => Self::Same,
            Some(_) => Self::Other,
            None => Self::Unknown,
        }
    }
}

#[derive(Debug)]
pub enum Miss {
    NoCandidate,
    Input { label: String, why: String },
    Fold(String),
    MissingCoverage,
    Store(fastgate_passes::Miss),
}

impl fmt::Display for Miss {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoCandidate => f.write_str("no readable question shape was stored"),
            Self::Input { label, why } => write!(f, "could not validate {label}: {why}"),
            Self::Fold(why) => write!(f, "could not fold the live answers: {why}"),
            Self::MissingCoverage => f.write_str("the pass's coverage could not be verified"),
            Self::Store(why) => why.fmt(f),
        }
    }
}

#[derive(Debug, Default)]
pub struct BatchTiming {
    pub seal_and_candidates: Duration,
    pub marks: Duration,
    pub pass_a: Duration,
    pub pass_b: Duration,
    pub lookups: Duration,
}

#[derive(Debug, Default)]
pub struct Batch {
    /// In the same order as the requested units.
    pub units: Vec<Lookup>,
    pub timing: BatchTiming,
}

/// Validates selected units against one live-tree cut. The caller holds the checkout lock and
/// applies its own coverage and sampling policies. The store must already be open.
pub fn validate_batch(
    store: &Store,
    checkout: &Checkout,
    roots: &Roots,
    units: &[Unit<'_>],
    workers: usize,
) -> fastgate_diag::Result<Batch> {
    validate(
        store,
        checkout,
        roots,
        units,
        workers,
        Purpose::Ordinary,
        |_| {},
    )
}

/// Landing validation always reads external content and enforces the landing pass policy.
pub fn validate_landing_batch(
    store: &Store,
    checkout: &Checkout,
    roots: &Roots,
    units: &[Unit<'_>],
    workers: usize,
) -> fastgate_diag::Result<Batch> {
    validate(
        store,
        checkout,
        roots,
        units,
        workers,
        Purpose::Landing,
        |_| {},
    )
}

/// Validates Cargo proof members in the same read-only cut as a verdict lookup and retains the
/// exact shape and answers of each admitted hit. The caller holds the checkout lock.
pub fn validate_cargo_inputs(
    store: &Store,
    checkout: &Checkout,
    roots: &Roots,
    units: &[Unit<'_>],
    workers: usize,
) -> fastgate_diag::Result<Batch> {
    validate(
        store,
        checkout,
        roots,
        units,
        workers,
        Purpose::CargoInputs,
        |_| {},
    )
}

#[derive(Clone, Copy)]
enum Purpose {
    Ordinary,
    Landing,
    CargoInputs,
}

#[derive(Clone, Copy)]
enum Step {
    CandidatesLoaded,
    LookupsDone,
}

fn validate(
    store: &Store,
    checkout: &Checkout,
    roots: &Roots,
    units: &[Unit<'_>],
    workers: usize,
    purpose: Purpose,
    mut step: impl FnMut(Step),
) -> fastgate_diag::Result<Batch> {
    if units.is_empty() {
        return Ok(Batch::default());
    }
    let started = Instant::now();
    let mut recipes: Vec<_> = units.iter().map(|unit| unit.weak).collect();
    recipes.sort_unstable();
    recipes.dedup();
    // An attempt that settles while the segment view is opening must still move the cut.
    let before = store.cut(&recipes, &[])?;
    let mut timing = BatchTiming {
        marks: started.elapsed(),
        ..BatchTiming::default()
    };
    let candidates_start = Instant::now();
    let seal = SealState::read(store, checkout)?;
    let segments = store.segments()?;
    let plan = plan::Plan::load(&segments, &seal, units)?;
    let memo = seal.memo(&recipes);
    timing.seal_and_candidates = candidates_start.elapsed();
    step(Step::CandidatesLoaded);
    let landing = matches!(purpose, Purpose::Landing);
    let capture_inputs = matches!(purpose, Purpose::CargoInputs);
    let read_start = capture_inputs
        .then(Moment::now)
        .transpose()
        .map_err(crate::attempt::not_stored)?;
    let inputs = live::validate(
        checkout,
        roots,
        &plan,
        live::Mode {
            workers,
            landing,
            runtime_revisions: false,
        },
        &memo,
        &mut timing,
    );
    let lookup_start = Instant::now();
    let validation = verify::Validation {
        store,
        checkout,
        segments: &segments,
        seal: &seal,
        plan: &plan,
        inputs: &inputs,
        checkout_digest: checkout_digest(checkout),
        landing,
        capture_inputs,
    };
    let pending = validation.lookup(units)?;
    timing.lookups = lookup_start.elapsed();
    step(Step::LookupsDone);
    let (units, mark_time) = admit(
        store, &recipes, units, &before, pending, started, read_start,
    )?;
    timing.marks += mark_time;
    Ok(Batch { units, timing })
}

fn admit(
    store: &Store,
    recipes: &[Digest],
    requested: &[Unit<'_>],
    before: &MarkCut,
    pending: Vec<verify::Pending>,
    started: Instant,
    read_start: Option<Moment>,
) -> fastgate_diag::Result<(Vec<Lookup>, Duration)> {
    let mark_start = Instant::now();
    let mut keys = pending
        .iter()
        .flat_map(verify::Pending::keys)
        .copied()
        .collect::<Vec<_>>();
    keys.sort_unstable();
    keys.dedup();
    let after = store.cut(recipes, &keys)?;
    let imported = read_start.map(|start| (Arc::new(after.clone()), start));
    let mark_time = mark_start.elapsed();
    let units = pending
        .into_iter()
        .zip(requested)
        .map(
            |(item, unit)| match before.admits_recipe(&after, &unit.weak) {
                Ok(()) => item.admit(before, &after, started, imported.as_ref()),
                Err(why) => Lookup::Miss(Miss::Store(why)),
            },
        )
        .collect();
    Ok((units, mark_time))
}
