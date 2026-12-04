//! Fold each candidate and look up its pass, then decide whether both mark cuts admit it.

use super::live::{Failure, Observation};
use super::plan::{Candidate, Plan};
use super::{CheckedInputs, Hit, ImportedProof, Lookup, Miss, ProducerCheckout, Unit};
use crate::checkout_facts;
use crate::seal::{SealState, SealedView};
use fastgate_answer::Moment;
use fastgate_passes::{Checkout, Found, MarkCut, Segments, Store};
use fastgate_tree::{
    Answer, Ask, Coverage, Digest, Facts, Fold, LabelId, Lane, PassRecord, Projection, Shape,
    pass_digest,
};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(super) struct Validation<'a> {
    pub store: &'a Store,
    pub checkout: &'a Checkout,
    pub segments: &'a Segments<'a>,
    pub seal: &'a SealState,
    pub plan: &'a Plan,
    pub inputs: &'a [Result<Observation, Failure>],
    pub checkout_digest: Digest,
    pub landing: bool,
    pub capture_inputs: bool,
}

pub(super) enum Pending {
    Hit { hit: Box<Hit>, keys: Vec<Digest> },
    Miss(Miss),
}

impl Pending {
    pub fn keys(&self) -> &[Digest] {
        match self {
            Self::Hit { keys, .. } => keys,
            Self::Miss(_) => &[],
        }
    }

    pub fn admit(
        self,
        before: &MarkCut,
        after: &MarkCut,
        began: Instant,
        imported: Option<&(Arc<MarkCut>, Moment)>,
    ) -> Lookup {
        match self {
            Self::Hit { mut hit, keys } => {
                for key in &keys {
                    if let Err(why) = before.admits(after, &hit.record.weak, key) {
                        return Lookup::Miss(Miss::Store(why));
                    }
                }
                if let Some((inputs, (cut, started))) = hit.inputs.as_mut().zip(imported) {
                    inputs.proof = Some(ImportedProof {
                        weak: hit.record.weak,
                        keys: keys.into(),
                        cut: Arc::clone(cut),
                        started: *started,
                    });
                }
                hit.validate_time = began.elapsed();
                Lookup::Hit(hit)
            }
            Self::Miss(why) => Lookup::Miss(why),
        }
    }
}

impl Validation<'_> {
    pub fn lookup(&self, units: &[Unit<'_>]) -> fastgate_diag::Result<Vec<Pending>> {
        units.iter().map(|unit| self.unit(unit)).collect()
    }

    fn unit(&self, unit: &Unit<'_>) -> fastgate_diag::Result<Pending> {
        let bound = match checkout_facts(unit.facts, self.checkout) {
            Ok(facts) => facts,
            Err(why) => return Ok(Pending::Miss(fold_failure(why))),
        };
        let sealed = self.seal.get(&unit.weak);
        let mut miss = Miss::NoCandidate;
        let mut hit = None;
        let mut keys = Vec::new();
        for candidate in self.plan.candidates(&unit.weak) {
            let validated = match self.validate(unit, candidate, sealed.as_ref(), &bound) {
                Ok(validated) => validated,
                Err(why) => {
                    miss = prefer(miss, why);
                    continue;
                }
            };
            // A failure proven by another shape or by the equivalent checkout-bound key still
            // blocks the credit. Observe every provable key in the same cut as the preferred hit.
            keys.extend(validated.lookups.iter().map(|lookup| lookup.key));
            if hit.is_none() {
                match self.find(unit.weak, &validated)? {
                    Ok(found) => hit = Some(found),
                    Err(why) if blocked(&why) => return Ok(Pending::Miss(why)),
                    Err(why) => miss = prefer(miss, why),
                }
            }
        }
        Ok(hit.map_or(Pending::Miss(miss), |hit| Pending::Hit { hit, keys }))
    }

    fn validate<'s>(
        &self,
        unit: &Unit<'_>,
        candidate: &'s Candidate,
        sealed: Option<&SealedView<'_>>,
        bound: &Facts,
    ) -> Result<Validated<'s>, Miss> {
        let (mut fold, evidence) = self.fold(candidate, sealed)?;
        let normal = fold.root(unit.facts).map_err(fold_failure)?;
        let rehashed_nodes = fold.rehashed();
        let local = fold.root(bound).map_err(fold_failure)?;
        let lookups = [(normal, false), (local, true)].map(|(answers, checkout_bound)| Key {
            answers,
            key: self.store.strong_key(&pass_digest(&unit.weak, &answers)),
            checkout_bound,
        });
        Ok(Validated {
            candidate,
            lookups,
            evidence,
            rehashed_nodes,
        })
    }

    fn find(
        &self,
        weak: Digest,
        validated: &Validated<'_>,
    ) -> fastgate_diag::Result<Result<Box<Hit>, Miss>> {
        let mut miss = Miss::NoCandidate;
        for key in &validated.lookups {
            match self.check(weak, validated, key)? {
                Ok(hit) => return Ok(Ok(hit)),
                Err(why) if blocked(&why) => return Ok(Err(why)),
                Err(why) => miss = prefer(miss, why),
            }
        }
        Ok(Err(miss))
    }

    fn fold<'s>(
        &self,
        candidate: &'s Candidate,
        sealed: Option<&SealedView<'_>>,
    ) -> Result<(Fold<'s>, Evidence), Miss> {
        let shape = &candidate.shape;
        let mut fold = Fold::portable(shape);
        restore(shape, &mut fold, sealed);
        let mut evidence = Evidence::default();
        for (id, &index) in shape.labels().zip(&candidate.questions) {
            let ask = shape.ask(id);
            let (observed, answer) = self.answer(shape, id, index, ask)?;
            evidence.add(observed, ask);
            fold.answer(id, &answer).map_err(fold_failure)?;
        }
        Ok((fold, evidence))
    }

    fn answer(
        &self,
        shape: &Shape,
        id: LabelId,
        index: usize,
        ask: Ask,
    ) -> Result<(&Observation, Answer), Miss> {
        let input = |why: Failure| Miss::Input {
            label: shape.label(id).to_string(),
            why: why.to_string(),
        };
        let observed = self.inputs[index].as_ref().map_err(|why| input(*why))?;
        let answer = observed.answer(ask).map_err(input)?;
        Ok((observed, answer))
    }

    fn capture(
        &self,
        candidate: &Candidate,
        checkout_bound: bool,
        lane: Lane,
    ) -> Result<CheckedInputs, Miss> {
        let shape = &candidate.shape;
        let mut answers = Vec::with_capacity(shape.label_count());
        let mut stamps = Vec::with_capacity(shape.label_count());
        for (id, &index) in shape.labels().zip(&candidate.questions) {
            let (observed, answer) = self.answer(shape, id, index, shape.ask(id))?;
            answers.push(answer);
            stamps.push(observed.confirmed_stamp());
        }
        Ok(CheckedInputs {
            shape: shape.clone(),
            answers,
            stamps,
            checkout_bound,
            lane,
            checkout: self.checkout_digest,
            proof: None,
        })
    }

    fn check(
        &self,
        weak: Digest,
        validated: &Validated<'_>,
        Key {
            key,
            answers,
            checkout_bound,
        }: &Key,
    ) -> fastgate_diag::Result<Result<Box<Hit>, Miss>> {
        let shape = &validated.candidate.shape;
        let hit = match self.segments.pass(key)? {
            Found::Pass(hit)
                if hit.record.shape == shape.digest()
                    && hit.record.weak == weak
                    && hit.record.answers == *answers
                    && hit.record.lane.projection() == Projection::Portable =>
            {
                hit
            }
            Found::Pass(_) => {
                return Ok(Err(Miss::Store(fastgate_passes::Miss::Damaged(
                    "the pass names another shape, recipe, answer root or projection".into(),
                ))));
            }
            Found::Miss(why) => return Ok(Err(Miss::Store(why))),
        };
        let coverage = self.segments.coverage(&hit.record.coverage)?;
        let Some(coverage) = coverage.filter(|coverage| coverage.check(shape).is_ok()) else {
            return Ok(Err(Miss::MissingCoverage));
        };
        Ok(self.build_hit(validated, hit.record, coverage, *checkout_bound))
    }

    fn build_hit(
        &self,
        validated: &Validated<'_>,
        record: PassRecord,
        coverage: Coverage,
        checkout_bound: bool,
    ) -> Result<Box<Hit>, Miss> {
        let lane = validated
            .evidence
            .lane(record.lane.clone())
            .map_err(fold_failure)?;
        let producer_checkout =
            ProducerCheckout::classify(record.producer_checkout, self.checkout_digest);
        if self.landing {
            crate::landing_pass(&record, &lane).map_err(|why| Miss::Fold(why.into()))?;
            if producer_checkout != ProducerCheckout::Same
                && matches!(&lane, Lane::Operational(reasons) if reasons.iter().any(|why| why == "no portability certificate"))
            {
                return Err(Miss::Fold(
                    "the landing pass has no portability certificate for this checkout".into(),
                ));
            }
        }
        let inputs = self
            .capture_inputs
            .then(|| self.capture(validated.candidate, checkout_bound, lane.clone()))
            .transpose()?
            .map(Box::new);
        let needs_cross_hedge = match producer_checkout {
            ProducerCheckout::Same => false,
            ProducerCheckout::Other => {
                self.segments
                    .cross_clean_count(&record.weak)
                    .unwrap_or_default()
                    < 100
            }
            ProducerCheckout::Unknown => true,
        };
        Ok(Box::new(Hit {
            producer_checkout,
            needs_cross_hedge,
            landing_calibrated: self.landing
                && self
                    .segments
                    .landing_clean_count(&record.weak)
                    .unwrap_or_default()
                    >= 100,
            generation: self.store.generation(),
            lane,
            record,
            coverage,
            validate_time: Duration::ZERO,
            rehashed_nodes: validated.rehashed_nodes,
            inputs,
        }))
    }
}

struct Key {
    key: Digest,
    answers: Digest,
    checkout_bound: bool,
}

struct Validated<'a> {
    candidate: &'a Candidate,
    lookups: [Key; 2],
    evidence: Evidence,
    rehashed_nodes: usize,
}

#[derive(Clone, Copy, Default)]
struct Evidence {
    operational_mount: bool,
    no_lease: bool,
}

impl Evidence {
    fn add(&mut self, answer: &Observation, ask: fastgate_tree::Ask) {
        self.operational_mount |= answer.operational_mount();
        self.no_lease |= answer.no_lease(ask);
    }

    fn lane(self, mut lane: Lane) -> fastgate_tree::Result<Lane> {
        if self.operational_mount {
            lane = lane.weaken("validation file system is operational-only")?;
        }
        if self.no_lease {
            lane = lane.weaken("no read lease")?;
        }
        Ok(lane)
    }
}

fn restore(shape: &Shape, fold: &mut Fold<'_>, sealed: Option<&SealedView<'_>>) {
    let Some(saved) = sealed.filter(|unit| {
        unit.shape == shape.digest()
            && unit.projection == fold.projection()
            && unit.label_count() == shape.label_count()
            && unit.node_count() == shape.node_count()
    }) else {
        return;
    };
    for id in shape.labels() {
        if let Some((own, walks)) = saved.label(id.index()) {
            fold.restore_label(id, own, walks);
        }
    }
    for id in shape.nodes() {
        if let Some(digest) = saved.node(id.index()) {
            fold.restore_node(id, digest);
        }
    }
}

fn fold_failure(why: fastgate_tree::Error) -> Miss {
    Miss::Fold(why.to_string())
}

fn blocked(why: &Miss) -> bool {
    matches!(
        why,
        Miss::Store(
            fastgate_passes::Miss::Refused
                | fastgate_passes::Miss::Quarantined
                | fastgate_passes::Miss::Unresolved
                | fastgate_passes::Miss::Reset
        )
    )
}

fn prefer(previous: Miss, later: Miss) -> Miss {
    if matches!(later, Miss::Store(fastgate_passes::Miss::Absent))
        && !matches!(previous, Miss::NoCandidate)
    {
        previous
    } else {
        later
    }
}
