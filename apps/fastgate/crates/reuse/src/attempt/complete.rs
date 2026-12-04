use super::{
    Attempt, Completed, CreditedPass, Disposition, PassDetails, Settlement, Verdict, not_stored,
};
use crate::{checkout_digest, checkout_facts, seal::SealedUnit};
use fastgate_answer::{Lease, Memo};
use fastgate_tree::{
    Answer, Digest, Facts, Fold, Label, Lane, PassRecord, Projection, pass_digest,
};
use fastgate_walk::{Credit, RunCredit, Seen, Walked};
use std::collections::BTreeMap;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

impl Attempt<'_> {
    pub(super) fn completed(
        &self,
        run: &Completed<'_>,
        memo: &mut Memo,
        lease: &dyn Lease,
    ) -> fastgate_diag::Result<Settlement> {
        self.completed_for(self.weak, run, memo, lease, false)
    }

    pub(super) fn completed_for(
        &self,
        weak: Digest,
        run: &Completed<'_>,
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
        walked.audit_witness(run.witness)?;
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
                self.credited(walked, &run.verdict, &answers, lane, (weak, facts), memo)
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
        let mut fold = fold_walk(walked, answers, &lane).map_err(not_stored)?;
        let root = fold.root(facts).map_err(not_stored)?;
        let key = self.store.strong_key(&pass_digest(&weak, &root));
        let Verdict::Passed(passed) = verdict else {
            if self.pending.is_some() {
                self.store.refuse(&key)?;
            }
            return Ok(Settlement::without_record(Disposition::Refused(key)).with_shape(shape));
        };
        let record = PassRecord {
            key,
            weak,
            shape: shape.digest(),
            answers: root,
            coverage: passed.coverage.digest(),
            counts: passed.counts,
            lane,
            run: passed.run.to_owned(),
            started_ms: passed.started_ms,
            finished_ms: passed.finished_ms,
            version: passed.version.map(str::to_owned),
            producer_checkout: Some(checkout_digest(self.checkout)),
        };
        passing(walked, &fold, record, passed, memo)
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
    walked: &'s Walked,
    answers: &[Answer],
    lane: &Lane,
) -> fastgate_tree::Result<Fold<'s>> {
    let shape = walked.shape();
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
    walked: &Walked,
    fold: &Fold<'_>,
    record: PassRecord,
    details: &PassDetails<'_>,
    memo: &Memo,
) -> fastgate_diag::Result<Settlement> {
    let shape = walked.shape();
    details.coverage.check(shape).map_err(not_stored)?;
    record.encode().map_err(not_stored)?;
    let stamps = shape
        .labels()
        .map(|id| match walked.seen(&shape.label(id)) {
            Some(Seen::Present(present)) => Some(*present.stamp()),
            _ => None,
        });
    let seal = SealedUnit::capture(&record, shape, fold, stamps, memo);
    Ok(Settlement {
        disposition: Disposition::Pass(record.key),
        shape: Some(shape.clone()),
        cross_clean: false,
        pass: Some(Box::new(CreditedPass {
            record,
            coverage: details.coverage.clone(),
            seal,
        })),
    })
}
