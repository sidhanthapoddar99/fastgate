//! Fold each candidate and look up its pass, then decide whether both mark cuts admit it.

use super::live::{Failure, Observation};
use super::plan::{Candidate, Plan};
use super::{Hit, Lookup, Miss, ProducerCheckout, Unit};
use crate::checkout_facts;
use crate::seal::{SealState, SealedView};
use fastgate_passes::{Checkout, Found, MarkCut, Segments, Store};
use fastgate_tree::{Digest, Facts, Fold, Lane, Projection, Shape, pass_digest};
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

    pub fn admit(self, before: &MarkCut, after: &MarkCut, began: Instant) -> Lookup {
        match self {
            Self::Hit { mut hit, keys } => {
                for key in keys {
                    if let Err(why) = before.admits(after, &hit.record.weak, &key) {
                        return Lookup::Miss(Miss::Store(why));
                    }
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
        let lookups = [normal, local].map(|answers| Key {
            answers,
            key: self.store.strong_key(&pass_digest(&unit.weak, &answers)),
        });
        Ok(Validated {
            shape: &candidate.shape,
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
            let input = |why: Failure| Miss::Input {
                label: shape.label(id).to_string(),
                why: why.to_string(),
            };
            let observed = self.inputs[index].as_ref().map_err(|why| input(*why))?;
            let answer = observed.answer(ask).map_err(input)?;
            evidence.add(observed, ask);
            fold.answer(id, &answer).map_err(fold_failure)?;
        }
        Ok((fold, evidence))
    }

    fn check(
        &self,
        weak: Digest,
        validated: &Validated<'_>,
        Key { key, answers }: &Key,
    ) -> fastgate_diag::Result<Result<Box<Hit>, Miss>> {
        let hit = match self.segments.pass(key)? {
            Found::Pass(hit)
                if hit.record.shape == validated.shape.digest()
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
        let Some(coverage) = coverage.filter(|coverage| coverage.check(validated.shape).is_ok())
        else {
            return Ok(Err(Miss::MissingCoverage));
        };
        let lane = match validated.evidence.lane(hit.record.lane.clone()) {
            Ok(lane) => lane,
            Err(why) => return Ok(Err(fold_failure(why))),
        };
        if self.landing
            && let Err(why) = crate::landing_pass(&hit.record, &lane)
        {
            return Ok(Err(Miss::Fold(why.into())));
        }
        let producer_checkout =
            ProducerCheckout::classify(hit.record.producer_checkout, self.checkout_digest);
        if self.landing
            && producer_checkout != ProducerCheckout::Same
            && matches!(&lane, Lane::Operational(reasons) if reasons.iter().any(|why| why == "no portability certificate"))
        {
            return Ok(Err(Miss::Fold(
                "the landing pass has no portability certificate for this checkout".into(),
            )));
        }
        let needs_cross_hedge = match producer_checkout {
            ProducerCheckout::Same => false,
            ProducerCheckout::Other => {
                self.segments.cross_clean_count(&weak).unwrap_or_default() < 100
            }
            ProducerCheckout::Unknown => true,
        };
        Ok(Ok(Box::new(Hit {
            producer_checkout,
            needs_cross_hedge,
            landing_calibrated: self.landing
                && self.segments.landing_clean_count(&weak).unwrap_or_default() >= 100,
            generation: self.store.generation(),
            lane,
            record: hit.record,
            coverage,
            validate_time: Duration::ZERO,
            rehashed_nodes: validated.rehashed_nodes,
        })))
    }
}

struct Key {
    key: Digest,
    answers: Digest,
}

struct Validated<'a> {
    shape: &'a Shape,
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
