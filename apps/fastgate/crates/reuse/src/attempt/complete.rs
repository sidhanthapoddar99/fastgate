use super::cargo::{self, Answers, CargoProofs};
use super::{
    Attempt, Completed, CreditedPass, Disposition, PassDetails, Settlement, Verdict, not_stored,
};
use crate::{checkout_digest, checkout_facts, seal::SealedUnit};
use fastgate_answer::{Lease, Memo, Stamp};
use fastgate_tree::{
    Answer, Coverage, Digest, Facts, Fold, Label, Lane, PassRecord, Projection, Shape, pass_digest,
};
use fastgate_walk::{Credit, RunCredit, Seen, Walked};
use std::collections::BTreeMap;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

impl Attempt<'_> {
    pub(super) fn completed(
        &self,
        run: &Completed<'_>,
        cargo: Option<&CargoProofs<'_>>,
        memo: &mut Memo,
        lease: &dyn Lease,
    ) -> fastgate_diag::Result<Settlement> {
        self.completed_for(self.weak, run, cargo, memo, lease, false)
    }

    pub(super) fn completed_for(
        &self,
        weak: Digest,
        run: &Completed<'_>,
        cargo: Option<&CargoProofs<'_>>,
        memo: &mut Memo,
        lease: &dyn Lease,
        checkout_only: bool,
    ) -> fastgate_diag::Result<Settlement> {
        // The checkout binding is reserved even for a pass that will use ordinary facts.
        let bound = checkout_facts(run.facts, self.checkout).map_err(not_stored)?;
        let walked = match run.walk {
            Ok(walked) => walked,
            Err(why) => return self.unkeyable(&run.verdict, why.to_string()),
        };
        if walked.checkout() != self.checkout.path()
            || !self.checkout.exists().map_err(not_stored)?
        {
            return Err(not_stored("the retired walk names another checkout"));
        }
        let cargo = cargo
            .filter(|proofs| {
                matches!(run.verdict, Verdict::Passed(_))
                    && (!proofs.rebuilt.is_empty() || !proofs.reused.is_empty())
            })
            .map(|proofs| {
                Ok::<_, Box<fastgate_diag::Diagnostic>>((
                    proofs,
                    proofs.imports(checkout_digest(self.checkout))?,
                ))
            })
            .transpose()?;
        if let Some((proofs, _)) = &cargo {
            cargo::audit_witness(walked, run.witness, self.start, proofs.reused)?;
        } else {
            walked.audit_witness(run.witness)?;
        }
        let proof = RunCredit {
            start: self.start,
            sealed_before: &BTreeMap::new(),
            host_before: Some(&self.host_before),
            allow_old_external: run.allow_old_external,
        };
        match walked.credit(proof, memo, lease).map_err(not_stored)? {
            Credit::Credited {
                answers,
                lane,
                checkout,
            } => {
                if checkout
                    .as_deref()
                    .is_some_and(|path| path != self.checkout.path())
                {
                    return Err(not_stored("the credit requires another checkout"));
                }
                let facts = if checkout_only || checkout.is_some() {
                    &bound
                } else {
                    run.facts
                };
                if let Some((proofs, imports)) = cargo {
                    let fresh = cargo::fresh_answers(walked, answers, lane);
                    let mut settlement =
                        self.credit_cargo(walked, run, fresh, facts, proofs, memo)?;
                    settlement.imports = imports;
                    Ok(settlement)
                } else {
                    self.credited(walked, &run.verdict, &answers, lane, (weak, facts), memo)
                }
            }
            Credit::ShapeOnly {
                uncredited,
                scratch,
            } => self.shape_only(walked, &run.verdict, &uncredited, &scratch),
        }
    }

    fn unkeyable(
        &self,
        verdict: &Verdict<'_>,
        reason: String,
    ) -> fastgate_diag::Result<Settlement> {
        let disposition = match verdict {
            Verdict::Passed(_) => Disposition::Unkeyable(reason),
            Verdict::Failed => {
                if self.pending.is_some() {
                    self.store.quarantine(&self.weak, &reason)?;
                }
                Disposition::Quarantined(reason)
            }
        };
        Ok(Settlement::without_record(disposition))
    }

    fn shape_only(
        &self,
        walked: &Walked,
        verdict: &Verdict<'_>,
        uncredited: &[Label],
        scratch: &[PathBuf],
    ) -> fastgate_diag::Result<Settlement> {
        let settlement = match verdict {
            Verdict::Passed(_) => Settlement::without_record(Disposition::ShapeOnly(
                uncredited_reason(uncredited, scratch),
            )),
            Verdict::Failed => self.unkeyable(
                verdict,
                "the failing run's answers did not span the run".into(),
            )?,
        };
        Ok(settlement.with_shape(walked.shape()))
    }

    fn credited(
        &self,
        walked: &Walked,
        verdict: &Verdict<'_>,
        answers: &[Answer],
        lane: Lane,
        (weak, facts): (Digest, &Facts),
        memo: &Memo,
    ) -> fastgate_diag::Result<Settlement> {
        let shape = walked.shape();
        let mut fold = fold_walk(walked, shape, answers, &lane).map_err(not_stored)?;
        let root = fold.root(facts).map_err(not_stored)?;
        let Verdict::Passed(passed) = verdict else {
            let key = self.store.strong_key(&pass_digest(&weak, &root));
            if self.pending.is_some() {
                self.store.refuse(&key)?;
            }
            return Ok(Settlement::without_record(Disposition::Refused(key)).with_shape(shape));
        };
        let record =
            self.pass_record(weak, (shape.digest(), root), lane, passed, passed.coverage)?;
        passing(shape, stamps(walked, shape), &fold, record, passed, memo)
    }

    pub(super) fn pass_answers(
        &self,
        walked: &Walked,
        fresh: &Answers,
        facts: &Facts,
        passed: &PassDetails<'_>,
        memo: &Memo,
    ) -> fastgate_diag::Result<Settlement> {
        let shape = &fresh.shape;
        let mut fold = fold_walk(walked, shape, &fresh.answers, &fresh.lane).map_err(not_stored)?;
        let root = fold.root(facts).map_err(not_stored)?;
        let record = self.pass_record(
            self.weak,
            (shape.digest(), root),
            fresh.lane.clone(),
            passed,
            passed.coverage,
        )?;
        passing(
            shape,
            fresh.stamps.iter().copied(),
            &fold,
            record,
            passed,
            memo,
        )
    }

    pub(super) fn pass_record(
        &self,
        weak: Digest,
        (shape, root): (Digest, Digest),
        lane: Lane,
        details: &PassDetails<'_>,
        coverage: &Coverage,
    ) -> fastgate_diag::Result<PassRecord> {
        let key = self.store.strong_key(&pass_digest(&weak, &root));
        let record = PassRecord {
            key,
            weak,
            shape,
            answers: root,
            coverage: coverage.digest(),
            counts: details.counts,
            lane,
            run: details.run.to_owned(),
            started_ms: details.started_ms,
            finished_ms: details.finished_ms,
            version: details.version.map(str::to_owned),
            producer_checkout: Some(checkout_digest(self.checkout)),
            script_environment: None,
        };
        record.encode().map_err(not_stored)?;
        Ok(record)
    }
}

fn uncredited_reason(uncredited: &[Label], scratch: &[PathBuf]) -> String {
    const EXAMPLES: usize = 8;
    let mut reason = String::from("some answers did not span the fresh run");
    if !uncredited.is_empty() {
        let labels = uncredited
            .iter()
            .take(EXAMPLES)
            .map(|label| abbreviated(label.to_string()))
            .collect::<Vec<_>>()
            .join(", ");
        reason.push_str(&format!(
            ". Uncredited labels ({}): {labels}",
            uncredited.len()
        ));
    }
    if !scratch.is_empty() {
        let paths = scratch
            .iter()
            .take(EXAMPLES)
            .map(|path| abbreviated(path.display().to_string()))
            .collect::<Vec<_>>()
            .join(", ");
        reason.push_str(&format!(
            ". Unproved scratch reads ({}): {paths}",
            scratch.len()
        ));
    }
    reason
}

fn abbreviated(mut value: String) -> String {
    const MAX_BYTES: usize = 512;
    if value.len() > MAX_BYTES {
        value.truncate(value.floor_char_boundary(MAX_BYTES));
        value.push_str("...");
    }
    value
}

fn fold_walk<'s>(
    walked: &Walked,
    shape: &'s Shape,
    answers: &[Answer],
    lane: &Lane,
) -> fastgate_tree::Result<Fold<'s>> {
    if answers.len() != shape.label_count() {
        return Err(fastgate_tree::Error::BadField("credited answer count"));
    }
    let mut fold = match lane.projection() {
        Projection::Portable => Fold::portable(shape),
        Projection::Raw => {
            let places = walked
                .places()
                .iter()
                .map(|(root, path)| (root.clone(), path.as_os_str().as_bytes().to_vec()))
                .collect();
            Fold::raw(shape, &places)?
        }
    };
    for (id, answer) in shape.labels().zip(answers) {
        fold.answer(id, answer)?;
    }
    Ok(fold)
}

fn passing(
    shape: &Shape,
    stamps: impl IntoIterator<Item = Option<Stamp>>,
    fold: &Fold<'_>,
    record: PassRecord,
    details: &PassDetails<'_>,
    memo: &Memo,
) -> fastgate_diag::Result<Settlement> {
    details.coverage.check(shape).map_err(not_stored)?;
    let seal = SealedUnit::capture(&record, shape, fold, stamps, memo);
    let mut settlement =
        Settlement::without_record(Disposition::Pass(record.key)).with_shape(shape);
    settlement.pass = Some(Box::new(CreditedPass {
        record,
        coverage: details.coverage.clone(),
        seal,
    }));
    Ok(settlement)
}

pub(super) fn stamps<'s>(
    walked: &'s Walked,
    shape: &'s Shape,
) -> impl Iterator<Item = Option<Stamp>> + 's {
    shape
        .labels()
        .map(|id| match walked.seen(&shape.label(id)) {
            Some(Seen::Present(present)) => Some(*present.stamp()),
            _ => None,
        })
}
