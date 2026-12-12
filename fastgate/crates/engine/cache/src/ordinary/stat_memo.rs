//! A checkout's stat memo can supply the file stats of the same receipt's verified content.

use super::{InputStamp, Results, feed, read};
use fastgate_base::hex;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

impl Results {
    pub fn prior_inputs(&self, root: &Path, selector: &str) -> Vec<InputStamp> {
        self.receipt(selector)
            .map(|receipt| self.with_memo(root, selector, receipt.inputs))
            .unwrap_or_default()
    }

    pub(super) fn with_memo(
        &self,
        root: &Path,
        selector: &str,
        saved: Vec<InputStamp>,
    ) -> Vec<InputStamp> {
        // A memo cannot supply a pass or alter its input paths or content digests.
        read::<Vec<InputStamp>>(&self.memo_path(root, selector))
            .filter(|memo| *memo == saved)
            .unwrap_or(saved)
    }

    pub(super) fn memo_path(&self, root: &Path, selector: &str) -> PathBuf {
        let mut hash = Sha256::new();
        feed(&mut hash, b"selector", selector.as_bytes());
        feed(
            &mut hash,
            b"physical checkout",
            root.as_os_str().as_encoded_bytes(),
        );
        self.folder
            .join(format!("stat-{}.json", hex::encode(hash.finalize())))
    }
}
