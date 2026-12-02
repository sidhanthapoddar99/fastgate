//! Use the same native pass and stat memo for fingerprint hints and hit verification.

use super::{Coverage, InputStamp, Lookup, Receipt, Results, SampleRate};
use std::path::Path;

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
    ) -> Lookup<(String, Coverage)> {
        self.store.lookup_verified(
            target,
            sample.for_declared(),
            || {
                self.receipt
                    .filter(|receipt| receipt.fresh_for(self.selector))
            },
            |saved| {
                if saved != current {
                    return false;
                }
                self.store
                    .refresh_memo(self.root, self.selector, saved, current);
                true
            },
            |receipt| {
                let coverage = receipt.coverage?;
                (coverage.checked > 0 && coverage.checked <= coverage.files)
                    .then(|| (receipt.run_id.clone(), coverage))
            },
        )
    }
}
