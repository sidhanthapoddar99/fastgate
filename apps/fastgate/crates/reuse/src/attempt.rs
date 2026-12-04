//! A writer settles its runs in one segment. An attempt's pending mark stays open until the
//! durable decision that the next reader should see: a pass, a refusal, or a run with no record.

mod complete;
mod cut;

use crate::candidates;
use crate::seal::{self, CutTargetDraft, SealState, SealedUnit, TargetRows};
use fastgate_answer::{Lease, Memo};
use fastgate_diag::{
    Diagnostic,
    codes::{home::PASS_NOT_STORED, run::RECORDER_WITNESS_MISSING},
};
use fastgate_passes::{Attempt as Pending, Batch, Checkout, Published, Store};
use fastgate_tree::{Counts, Coverage, Digest, Facts, PassRecord, Shape};
use fastgate_walk::{Enrolment, HostBefore, Refusal, Roots, RunStart, Walked, enrol_reads};
use std::fmt::Display;
use std::path::PathBuf;

pub struct Writer<'s> {
    store: &'s Store,
    checkout: &'s Checkout,
    batch: Batch,
    ends: Vec<Pending<'s>>,
    seals: Vec<SealedUnit>,
    cut_targets: TargetRows,
    refused: Vec<Digest>,
}

/// One begun run. Dropping it leaves a pending mark, because no outcome was made durable.
#[must_use = "prepare the attempt's outcome before dropping it"]
pub struct Attempt<'s> {
    store: &'s Store,
    checkout: &'s Checkout,
    pending: Pending<'s>,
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
        if roots.checkout() != self.checkout.path()
            || !self.checkout.exists().map_err(not_stored)?
        {
            return Err(not_stored("the attempt's roots name another checkout"));
        }
        let host_before = self.enrol(weak, roots, enrolment, memo, lease)?;
        let pending = self.store.begin(weak)?;
        match RunStart::now() {
            Ok(start) => Ok(Attempt {
                store: self.store,
                checkout: self.checkout,
                pending,
                start,
                host_before,
            }),
            Err(why) => {
                pending.end()?;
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
        enrol_reads(roots, inputs, memo, lease).map_err(not_stored)
    }

    /// Adds a prepared outcome. Refusals are already durable when this method receives them.
    pub fn push(&mut self, finished: Finished<'s>) -> fastgate_diag::Result<Disposition> {
        let Finished {
            attempt,
            settlement,
        } = finished;
        if !std::ptr::eq(self.store, attempt.store) || self.checkout != attempt.checkout {
            return Err(not_stored(
                "the finished attempt belongs to another writer's store or checkout",
            ));
        }
        if let Some(shape) = settlement.shape {
            if let Some(pass) = settlement.pass {
                self.batch.pass(pass.record, &shape, &pass.coverage)?;
                self.seals.extend(pass.seal);
            } else {
                self.batch.shape(attempt.pending.weak(), &shape)?;
            }
        }
        if matches!(settlement.disposition, Disposition::Refused(_)) {
            self.refused.push(*attempt.pending.weak());
        }
        self.ends.push(attempt.pending);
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
            || !matches!(run.verdict, Verdict::Passed(_))
        {
            return Err(not_stored(
                "the cut unit is outside the passing target attempt",
            ));
        }
        let settlement = target.completed_for(weak, run, memo, lease)?;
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
            self.batch.shape(target.pending.weak(), &shape)?;
            Ok(None)
        }
    }

    /// Makes the segment durable and publishes case columns while their pending marks are held.
    pub fn publish(self) -> fastgate_diag::Result<Option<Published>> {
        let borrowed = self.ends.iter().collect::<Vec<_>>();
        let written = self.store.publish(&self.batch, &borrowed)?;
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
}

impl<'s> Attempt<'s> {
    /// Ends a retired attempt without storing evidence. Use this when returning an error
    /// that prevents the caller from reaching its normal batch publication.
    pub fn end_retired_without_record(self) -> fastgate_diag::Result<()> {
        self.pending.end()
    }

    /// Refuses reuse for a retired sample whose verdict disproved the cached pass, even when
    /// this attempt cannot supply a complete new question log.
    pub fn refuse_retired_sample(self) -> fastgate_diag::Result<()> {
        self.store
            .quarantine(self.pending.weak(), "a sampled file failed")?;
        self.pending.end()
    }

    pub fn prepare(
        self,
        outcome: Outcome<'_>,
        memo: &mut Memo,
        lease: &dyn Lease,
    ) -> fastgate_diag::Result<Finished<'s>> {
        let settlement = match outcome {
            Outcome::Completed(run) => return self.prepare_completed(run, memo, lease),
            Outcome::Cancelled => Settlement::without_record(Disposition::Cancelled),
            Outcome::Partial => Settlement::without_record(Disposition::Partial),
            Outcome::Unretired => Settlement::without_record(Disposition::Unretired),
        };
        Ok(Finished {
            attempt: self,
            settlement,
        })
    }

    fn prepare_completed(
        self,
        run: Completed<'_>,
        memo: &mut Memo,
        lease: &dyn Lease,
    ) -> fastgate_diag::Result<Finished<'s>> {
        match self.completed(&run, memo, lease) {
            Ok(settlement) => Ok(Finished {
                attempt: self,
                settlement,
            }),
            Err(error) => {
                if matches!(run.verdict, Verdict::Failed) || error.code == &RECORDER_WITNESS_MISSING
                {
                    self.store.quarantine(self.pending.weak(), &error.cause)?;
                }
                self.pending.end()?;
                Err(error)
            }
        }
    }
}

impl Settlement {
    fn without_record(disposition: Disposition) -> Self {
        Self {
            disposition,
            shape: None,
            pass: None,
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
