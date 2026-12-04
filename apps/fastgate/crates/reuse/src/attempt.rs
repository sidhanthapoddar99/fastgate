//! A writer settles its runs in one segment. An attempt's pending mark stays open until the
//! durable decision that the next reader should see: a pass, a refusal, or a run with no record.

mod cargo;
mod complete;
mod cut;

use self::cargo::{Companion, validate_imports};
use crate::batch::ImportedProof;
use crate::candidates;
use crate::seal::{self, CutTargetDraft, SealState, SealedUnit, TargetRows};
use fastgate_answer::{Lease, Memo};
use fastgate_diag::{
    Diagnostic,
    codes::{home::PASS_NOT_STORED, run::RECORDER_WITNESS_MISSING},
};
use fastgate_passes::{Attempt as Pending, Batch, Checkout, Published, Store};
use fastgate_tree::{Counts, Coverage, Digest, Facts, PassRecord, Shape};
use fastgate_walk::{
    Enrolment, HostBefore, Refusal, Roots, RunStart, Walked, enrol_reads, enrol_reads_with_memo,
};
use std::collections::BTreeSet;
use std::fmt::Display;
use std::path::PathBuf;

pub use cargo::{CargoProofs, combined_cargo_shape};

pub struct Writer<'s> {
    store: &'s Store,
    checkout: &'s Checkout,
    batch: Batch,
    ends: Vec<Pending<'s>>,
    seals: Vec<SealedUnit>,
    cut_targets: TargetRows,
    refused: Vec<Digest>,
    deferred: Option<Vec<Deferred>>,
    companions: BTreeSet<Digest>,
    imports: Vec<ImportedProof>,
}

/// A speculative run keeps its attempts and marks private until admission authorizes publication.
struct Deferred {
    weak: Digest,
    mark: Option<Mark>,
}

enum Mark {
    Refuse(Digest),
    Quarantine(String),
}

/// One begun run. Dropping it leaves a pending mark, because no outcome was made durable.
#[must_use = "prepare the attempt's outcome before dropping it"]
pub struct Attempt<'s> {
    store: &'s Store,
    checkout: &'s Checkout,
    pending: Option<Pending<'s>>,
    weak: Digest,
    start: RunStart,
    host_before: HostBefore,
}

/// One run's post-launch outcome. Only a complete, retired run may publish evidence.
pub enum Outcome<'a> {
    Completed(Completed<'a>),
    Cancelled,
    Partial,
    Unretired,
}

/// The result of walking the retired run and the independent inputs to its verdict.
pub struct Completed<'a> {
    pub walk: Result<&'a Walked, &'a Refusal>,
    pub witness: &'a [PathBuf],
    pub facts: &'a Facts,
    pub allow_old_external: bool,
    pub verdict: Verdict<'a>,
}

pub enum Verdict<'a> {
    Passed(PassDetails<'a>),
    Failed,
}

pub struct PassDetails<'a> {
    pub coverage: &'a Coverage,
    pub counts: Counts,
    pub run: &'a str,
    pub started_ms: u64,
    pub finished_ms: u64,
    pub version: Option<&'a str>,
}

/// Prepared work owns its pending mark until the writer adds it to the publication.
#[must_use = "give the prepared attempt to its writer"]
pub struct Finished<'s> {
    attempt: Attempt<'s>,
    settlement: Settlement,
    landing_clean: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Disposition {
    Pass(Digest),
    Refused(Digest),
    Quarantined(String),
    ShapeOnly(String),
    Unkeyable(String),
    Cancelled,
    Partial,
    Unretired,
}

struct Settlement {
    disposition: Disposition,
    shape: Option<Shape>,
    pass: Option<Box<CreditedPass>>,
    cross_clean: bool,
    companions: Vec<Companion>,
    imports: Vec<ImportedProof>,
}

struct CreditedPass {
    record: PassRecord,
    coverage: Coverage,
    seal: Option<SealedUnit>,
}

impl<'s> Writer<'s> {
    /// The caller holds the checkout lock while this writer enrolls, runs, and updates the seal.
    pub fn new(store: &'s Store, checkout: &'s Checkout) -> Self {
        Self {
            store,
            checkout,
            batch: Batch::new(),
            ends: Vec::new(),
            seals: Vec::new(),
            cut_targets: TargetRows::new(),
            refused: Vec::new(),
            deferred: None,
            companions: BTreeSet::new(),
            imports: Vec::new(),
        }
    }

    /// Prepare outcomes without writing pending, refusal, quarantine or pass records.
    /// The caller must fence publication against foreground admission and checkout edits.
    pub fn speculative(store: &'s Store, checkout: &'s Checkout) -> Self {
        Self {
            deferred: Some(Vec::new()),
            ..Self::new(store, checkout)
        }
    }

    /// Enrols the likely inputs, writes the pending mark and dates this attempt before launch.
    /// For test targets, pass the W from [`Store::weak_for_target`].
    pub fn begin(
        &self,
        weak: &Digest,
        roots: &Roots,
        enrolment: Enrolment<'_>,
        memo: &mut Memo,
        lease: &dyn Lease,
    ) -> fastgate_diag::Result<Attempt<'s>> {
        self.begin_attempt(weak, roots, enrolment, memo, lease, false)
    }

    /// Enrols an operational run, verifying live names before accepting dated digest evidence.
    pub fn begin_dated(
        &self,
        weak: &Digest,
        roots: &Roots,
        enrolment: Enrolment<'_>,
        memo: &mut Memo,
    ) -> fastgate_diag::Result<Attempt<'s>> {
        self.begin_attempt(
            weak,
            roots,
            enrolment,
            memo,
            &fastgate_answer::NoLease,
            true,
        )
    }

    fn begin_attempt(
        &self,
        weak: &Digest,
        roots: &Roots,
        enrolment: Enrolment<'_>,
        memo: &mut Memo,
        lease: &dyn Lease,
        dated: bool,
    ) -> fastgate_diag::Result<Attempt<'s>> {
        if roots.checkout() != self.checkout.path()
            || !self.checkout.exists().map_err(not_stored)?
        {
            return Err(not_stored("the attempt's roots name another checkout"));
        }
        let host_before = self.enrol(weak, roots, enrolment, memo, lease, dated)?;
        let pending = self
            .deferred
            .is_none()
            .then(|| self.store.begin(weak))
            .transpose()?;
        match RunStart::now() {
            Ok(start) => Ok(Attempt {
                store: self.store,
                checkout: self.checkout,
                pending,
                weak: *weak,
                start,
                host_before,
            }),
            Err(why) => {
                end(pending)?;
                Err(not_stored(why))
            }
        }
    }

    fn enrol(
        &self,
        weak: &Digest,
        roots: &Roots,
        enrolment: Enrolment<'_>,
        memo: &mut Memo,
        lease: &dyn Lease,
        dated: bool,
    ) -> fastgate_diag::Result<HostBefore> {
        let seal = SealState::read(self.store, self.checkout)?;
        let sealed = seal.get(weak).map(|unit| unit.shape);
        let segments = self.store.segments()?;
        let stored: Vec<_> = candidates::ordered(&segments, sealed, weak)?
            .filter_map(|digest| segments.shape(&digest))
            .collect();
        let candidates: Vec<_> = enrolment
            .candidates
            .iter()
            .copied()
            .chain(&stored)
            .collect();
        let inputs = Enrolment {
            candidates: &candidates,
            ..enrolment
        };
        if dated && self.deferred.is_none() {
            let saved = seal.memo(&[*weak]);
            return enrol_reads_with_memo(roots, inputs, memo, &saved).map_err(not_stored);
        }
        enrol_reads(roots, inputs, memo, lease).map_err(not_stored)
    }

    /// Adds a prepared outcome. Refusals are already durable when this method receives them.
    pub fn push(&mut self, finished: Finished<'s>) -> fastgate_diag::Result<Disposition> {
        let Finished {
            attempt,
            settlement,
            landing_clean,
        } = finished;
        if !std::ptr::eq(self.store, attempt.store)
            || self.checkout != attempt.checkout
            || self.deferred.is_some() != attempt.pending.is_none()
        {
            return Err(not_stored(
                "the finished attempt belongs to another writer's store or checkout",
            ));
        }
        if let Some(shape) = settlement.shape {
            if let Some(pass) = settlement.pass {
                let key = pass.record.key;
                self.batch.pass(pass.record, &shape, &pass.coverage)?;
                if let Some(pending) = attempt.pending.as_ref().filter(|_| settlement.cross_clean) {
                    self.batch.cross_clean(pending, &key)?;
                }
                if let Some(pending) = attempt.pending.as_ref().filter(|_| landing_clean) {
                    self.batch.landing_clean(pending, &key)?;
                }
                // Each idle unit has its own grant. Reuse its segment without rewriting the
                // checkout-wide seal after every small speculative job.
                if self.deferred.is_none() {
                    self.seals.extend(pass.seal);
                }
            } else {
                self.batch.shape(&attempt.weak, &shape)?;
            }
        }
        if matches!(settlement.disposition, Disposition::Refused(_)) {
            self.refused.push(attempt.weak);
        }
        for companion in settlement.companions {
            self.companions.insert(companion.record.weak);
            self.batch
                .pass(companion.record, &companion.shape, &companion.coverage)?;
        }
        self.imports.extend(settlement.imports);
        if let Some(pending) = attempt.pending {
            self.ends.push(pending);
        } else if let Some(deferred) = &mut self.deferred {
            let mark = match &settlement.disposition {
                Disposition::Refused(key) => Some(Mark::Refuse(*key)),
                Disposition::Quarantined(reason) => Some(Mark::Quarantine(reason.clone())),
                _ => None,
            };
            if mark.is_some() || matches!(settlement.disposition, Disposition::Pass(_)) {
                deferred.push(Deferred {
                    weak: attempt.weak,
                    mark,
                });
            }
        }
        Ok(settlement.disposition)
    }

    /// Queues a judged inventory for publication with its credited folds. The target's begun
    /// attempt must have been pushed to this writer and retains its mark through the update.
    pub fn record_cut_target(&mut self, target: CutTargetDraft) -> fastgate_diag::Result<()> {
        target.check()?;
        if !self
            .ends
            .iter()
            .any(|attempt| attempt.weak() == &target.weak)
        {
            return Err(not_stored(
                "the cut target has no settled attempt in this writer",
            ));
        }
        if self.cut_targets.contains_key(&target.weak) {
            return Err(not_stored(
                "the cut target was recorded twice in the same writer",
            ));
        }
        self.cut_targets.insert(target.weak, target);
        Ok(())
    }

    /// Stage one Rust cohort's questions with the enclosing target's before-launch witness.
    /// No cohort pass is exposed until the enclosing attempt and authenticated inventory settle.
    pub fn credit_cut_unit(
        &mut self,
        target: &Attempt<'s>,
        weak: Digest,
        run: &Completed<'_>,
        memo: &mut Memo,
        lease: &dyn Lease,
    ) -> fastgate_diag::Result<Option<crate::CutUnit>> {
        if !std::ptr::eq(self.store, target.store)
            || self.checkout != target.checkout
            || self.deferred.is_some()
            || target.pending.is_none()
            || !matches!(run.verdict, Verdict::Passed(_))
        {
            return Err(not_stored(
                "the cut unit is outside the passing target attempt",
            ));
        }
        let settlement = target.completed_for(weak, run, None, memo, lease, true)?;
        let Some(shape) = settlement.shape else {
            return Ok(None);
        };
        if let Some(pass) = settlement.pass {
            let Some(seal) = pass.seal else {
                return Ok(None);
            };
            let unit = crate::CutUnit {
                weak: pass.record.weak,
                shape: pass.record.shape,
                key: pass.record.key,
            };
            self.batch.pass(pass.record, &shape, &pass.coverage)?;
            self.seals.push(seal);
            Ok(Some(unit))
        } else {
            self.batch.shape(&target.weak, &shape)?;
            Ok(None)
        }
    }

    /// Makes the segment durable and publishes case columns while their pending marks are held.
    pub fn publish(self) -> fastgate_diag::Result<Option<Published>> {
        self.publish_stepped(&mut |_| {})
    }

    /// Publishes with test checkpoints before and after installation of the segment.
    #[doc(hidden)]
    pub fn publish_stepped(
        mut self,
        step: &mut dyn FnMut(fastgate_passes::Step),
    ) -> fastgate_diag::Result<Option<Published>> {
        if let Some(deferred) = self.deferred.take() {
            self.activate(deferred)?;
        }
        self.begin_companions()?;
        let borrowed = self.ends.iter().collect::<Vec<_>>();
        let mut rejected = false;
        let mut check = || {
            let result = validate_imports(self.store, &self.imports);
            rejected = result.is_err();
            result
        };
        let checked = (!self.imports.is_empty())
            .then_some(&mut check as &mut dyn FnMut() -> fastgate_diag::Result<()>);
        let result = self
            .store
            .publish_checked(&self.batch, &borrowed, step, checked);
        if rejected {
            for pending in self.ends {
                pending.end()?;
            }
            return result;
        }
        let written = result?;
        if written.is_none() {
            for weak in self.refused {
                // An older shape may not derive the refused key on its own.
                self.store
                    .quarantine(&weak, "the failed run's question tree could not be stored")?;
            }
        }
        let ordinary = self.cut_targets.is_empty();
        let mut seals = self.seals;
        if written.is_some() && !ordinary {
            seal::write(
                self.store,
                self.checkout,
                std::mem::take(&mut seals),
                self.cut_targets,
            )?;
        }
        for pending in self.ends {
            pending.end()?;
        }
        if written.is_some() && ordinary && !seals.is_empty() {
            seal::write(self.store, self.checkout, seals, TargetRows::new())?;
        }
        Ok(written)
    }

    fn begin_companions(&mut self) -> fastgate_diag::Result<()> {
        let held: BTreeSet<_> = self.ends.iter().map(|pending| *pending.weak()).collect();
        for weak in self.companions.difference(&held) {
            self.ends.push(self.store.begin(weak)?);
        }
        Ok(())
    }

    fn activate(&mut self, attempts: Vec<Deferred>) -> fastgate_diag::Result<()> {
        if self.store.live_generation()? != self.store.generation() {
            return Err(not_stored(
                "the pass store was reset during speculative work",
            ));
        }
        for deferred in attempts {
            let pending = self.store.begin(&deferred.weak)?;
            match deferred.mark {
                Some(Mark::Refuse(key)) => {
                    self.store.refuse(&key)?;
                }
                Some(Mark::Quarantine(reason)) => {
                    self.store.quarantine(&deferred.weak, &reason)?;
                }
                None => {}
            }
            self.ends.push(pending);
        }
        Ok(())
    }
}

fn end(pending: Option<Pending<'_>>) -> fastgate_diag::Result<()> {
    match pending {
        Some(pending) => pending.end(),
        None => Ok(()),
    }
}

impl<'s> Attempt<'s> {
    /// Enrols artifact directory metadata from a capture made before launching Cargo.
    pub fn add_cargo_directories(
        &mut self,
        roots: &Roots,
        snapshot: &fastgate_answer::ArtifactSnapshot,
    ) {
        self.host_before.add_cargo_directories(roots, snapshot);
    }

    /// Ends a retired attempt without storing evidence. Use this when returning an error
    /// that prevents the caller from reaching its normal batch publication.
    pub fn end_retired_without_record(self) -> fastgate_diag::Result<()> {
        end(self.pending)
    }

    /// Refuses reuse for a retired sample whose verdict disproved the cached pass, even when
    /// this attempt cannot supply a complete new question log.
    pub fn refuse_retired_sample(self) -> fastgate_diag::Result<()> {
        let Some(pending) = self.pending else {
            return Err(not_stored(
                "a speculative attempt cannot publish a sample refusal",
            ));
        };
        self.store.quarantine(&self.weak, "a sampled file failed")?;
        pending.end()
    }

    pub fn prepare(
        self,
        outcome: Outcome<'_>,
        memo: &mut Memo,
        lease: &dyn Lease,
    ) -> fastgate_diag::Result<Finished<'s>> {
        self.prepare_with(outcome, None, memo, lease)
    }

    fn prepare_with(
        self,
        outcome: Outcome<'_>,
        cargo: Option<&CargoProofs<'_>>,
        memo: &mut Memo,
        lease: &dyn Lease,
    ) -> fastgate_diag::Result<Finished<'s>> {
        let settlement = match outcome {
            Outcome::Completed(run) => return self.prepare_completed(run, cargo, memo, lease),
            Outcome::Cancelled => Settlement::without_record(Disposition::Cancelled),
            Outcome::Partial => Settlement::without_record(Disposition::Partial),
            Outcome::Unretired => Settlement::without_record(Disposition::Unretired),
        };
        Ok(Finished {
            attempt: self,
            settlement,
            landing_clean: false,
        })
    }

    pub fn prepare_cargo(
        self,
        outcome: Outcome<'_>,
        proofs: &CargoProofs<'_>,
        memo: &mut Memo,
        lease: &dyn Lease,
    ) -> fastgate_diag::Result<Finished<'s>> {
        self.prepare_with(outcome, Some(proofs), memo, lease)
    }

    fn prepare_completed(
        self,
        run: Completed<'_>,
        cargo: Option<&CargoProofs<'_>>,
        memo: &mut Memo,
        lease: &dyn Lease,
    ) -> fastgate_diag::Result<Finished<'s>> {
        match self.completed(&run, cargo, memo, lease) {
            Ok(settlement) => Ok(Finished {
                attempt: self,
                settlement,
                landing_clean: false,
            }),
            Err(error) => {
                if matches!(run.verdict, Verdict::Failed) || error.code == &RECORDER_WITNESS_MISSING
                {
                    if self.pending.is_none() {
                        return Ok(Finished {
                            attempt: self,
                            landing_clean: false,
                            settlement: Settlement::without_record(Disposition::Quarantined(
                                error.cause,
                            )),
                        });
                    }
                    self.store.quarantine(&self.weak, &error.cause)?;
                }
                end(self.pending)?;
                Err(error)
            }
        }
    }
}

impl Finished<'_> {
    /// Requests credit for this completed cross-checkout sample of the authenticated key.
    ///
    /// Credit requires the ordinary writer to publish a fresh pass with the same key.
    pub fn mark_cross_clean(&mut self, expected: Digest) {
        self.settlement.cross_clean = self.matches_sampled_pass(expected);
    }

    /// Requests landing sample credit for a settled pass with the exact sampled key.
    pub fn mark_landing_clean(&mut self, expected: Digest) {
        self.landing_clean = self.matches_sampled_pass(expected);
    }

    fn matches_sampled_pass(&self, expected: Digest) -> bool {
        self.attempt.pending.is_some()
            && self
                .settlement
                .pass
                .as_ref()
                .is_some_and(|pass| pass.record.key == expected)
    }
}

impl Settlement {
    fn without_record(disposition: Disposition) -> Self {
        Self {
            disposition,
            shape: None,
            pass: None,
            cross_clean: false,
            companions: Vec::new(),
            imports: Vec::new(),
        }
    }

    fn with_shape(mut self, shape: &Shape) -> Self {
        self.shape = Some(shape.clone());
        self
    }
}

pub(crate) fn not_stored(why: impl Display) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &PASS_NOT_STORED,
        format!("the pass was not stored: {why}"),
    ))
}
