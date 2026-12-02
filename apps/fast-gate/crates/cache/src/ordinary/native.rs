//! Use the same native pass and stat memo for fingerprint hints and hit verification.

use super::{Coverage, InputStamp, Lookup, PassEvidence, Receipt, Refusal, Results, SampleRate};
use crate::{
    Unkeyable,
    maintenance::{record_disable_checked, reset_generation},
};
use serde::{Deserialize, Serialize};
use std::{io, path::Path};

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

    pub fn native_generation(&self, target: &str) -> Result<ResetToken, &'static str> {
        self.generation(target)
            .map(ResetToken)
            .map_err(|why| match why {
                Refusal::Disabled => "a sampled verdict disagreed and disabled reuse",
                Refusal::Miss(why) => why,
            })
    }

    pub fn native_enabled_at(&self, target: &str, reset: &ResetToken) -> bool {
        self.native_generation(target)
            .is_ok_and(|current| current == *reset)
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
            target,
            selector,
            run_id,
            inputs,
            PassEvidence {
                native: Some(evidence),
                ..PassEvidence::default()
            },
        )
    }

    pub fn disable_native(&self, target: &str, reset: &ResetToken) -> Result<(), Unkeyable> {
        record_disable_checked(
            &self.disabled(target),
            Some(target),
            "sampled typecheck verdict disagreed",
            |marker| {
                if reset_generation(marker)? != reset.0 {
                    return Err(io::Error::other(
                        "the target was re-enabled before the sample was saved",
                    ));
                }
                Ok(())
            },
        )
        .map_err(super::unavailable)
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
        reset: &ResetToken,
    ) -> Lookup<(String, Coverage)> {
        let Some(receipt) = self
            .receipt
            .filter(|receipt| receipt.fresh_for(self.selector))
        else {
            return Lookup::Miss("no previous pass for this command, tools and environment");
        };
        let receipt = match self
            .store
            .verify_receipt(self.root, target, receipt, |saved| {
                if saved != current {
                    return false;
                }
                self.store
                    .refresh_memo(self.root, self.selector, &saved, current);
                true
            }) {
            Ok(receipt) => receipt,
            Err(why) => return why.lookup(),
        };
        if receipt.reset != reset.0 {
            return Lookup::Miss("the target was re-enabled during typecheck preparation");
        }
        let Some(coverage) = receipt
            .coverage
            .filter(|coverage| coverage.checked > 0 && coverage.checked <= coverage.files)
        else {
            return Lookup::Miss("the previous pass did not record coverage for this check");
        };
        let credit = (receipt.run_id, coverage);
        match sample.for_declared().sample() {
            Ok(true) => Lookup::Sample(credit),
            Ok(false) => Lookup::Hit(credit),
            Err(_) => Lookup::Miss("the cache sampler could not be read"),
        }
    }
}
