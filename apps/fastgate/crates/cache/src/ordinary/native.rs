//! Use the same native pass and stat memo for fingerprint hints and hit verification.

use super::{
    Attempt, BoundLookup, Coverage, InputStamp, Lookup, PassEvidence, Receipt, Results, SampleRate,
    lookup::verified_receipt,
};
use crate::Unkeyable;
use fastgate_observe::ordinary::compare_inputs;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct ResetToken(pub(super) Option<Vec<u8>>);

pub struct NativeEvidence {
    pub coverage: Coverage,
    pub reset: ResetToken,
}

pub struct NativePass<'a> {
    store: &'a Results,
    root: &'a Path,
    selector: &'a str,
    receipt: Option<Receipt>,
}

impl Results {
    pub fn native_pass<'a>(&'a self, root: &'a Path, selector: &'a str) -> NativePass<'a> {
        let receipt = self.receipt(selector).map(|mut receipt| {
            receipt.inputs = self.with_memo(root, selector, receipt.inputs);
            receipt
        });
        NativePass {
            store: self,
            root,
            selector,
            receipt,
        }
    }

    pub fn native_enabled_at(&self, target: &str, reset: &ResetToken) -> bool {
        self.begin(target)
            .is_ok_and(|attempt| attempt.reset == reset.0)
    }

    // The private worker packet carries only the token, so attach it to the verified unit.
    fn native_attempt(&self, target: &str, reset: ResetToken) -> Attempt {
        Attempt {
            target: target.into(),
            marker: self.disabled(target),
            reset: reset.0,
        }
    }

    pub fn remember_native(
        &self,
        root: &Path,
        target: &str,
        selector: &str,
        run_id: &str,
        inputs: Vec<InputStamp>,
        evidence: NativeEvidence,
    ) -> Result<(), Unkeyable> {
        self.write_pass(
            root,
            &self.native_attempt(target, evidence.reset),
            selector,
            run_id,
            inputs,
            PassEvidence {
                coverage: Some(evidence.coverage),
                ..PassEvidence::default()
            },
        )
    }

    pub fn disable_native(&self, target: &str, reset: &ResetToken) -> Result<(), Unkeyable> {
        let attempt = self.native_attempt(target, reset.clone());
        if self.disable(&attempt, "sampled typecheck verdict disagreed")? {
            Ok(())
        } else {
            Err(Unkeyable(
                "the target was re-enabled before the sample was saved".into(),
            ))
        }
    }
}

impl Attempt {
    pub fn into_reset_token(self) -> ResetToken {
        ResetToken(self.reset)
    }
}

impl NativePass<'_> {
    pub fn inputs(&self) -> Vec<InputStamp> {
        self.receipt
            .as_ref()
            .map(|receipt| receipt.inputs.clone())
            .unwrap_or_default()
    }

    pub fn lookup(
        self,
        target: &str,
        sample: SampleRate,
        current: &[InputStamp],
    ) -> BoundLookup<(String, Coverage)> {
        let candidate = verified_receipt(
            self.receipt
                .filter(|receipt| receipt.fresh_for(self.selector)),
            self.root,
            |saved| {
                compare_inputs(&saved, current)?;
                self.store
                    .refresh_memo(self.root, self.selector, &saved, current);
                Ok(())
            },
        );
        self.store.bind_lookup(target, candidate, |receipt| {
            let Some(coverage) = receipt
                .coverage
                .filter(|coverage| coverage.checked > 0 && coverage.checked <= coverage.files)
            else {
                return Lookup::Miss(
                    "the previous pass did not record coverage for this check".into(),
                );
            };
            let credit = (receipt.run_id, coverage);
            match sample.for_declared().sample() {
                Ok(true) => Lookup::Sample(credit),
                Ok(false) => Lookup::Hit(credit),
                Err(_) => Lookup::Miss("the cache sampler could not be read".into()),
            }
        })
    }
}
