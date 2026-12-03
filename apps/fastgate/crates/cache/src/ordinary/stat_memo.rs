//! Each consuming checkout can refresh the stat of the same receipt's verified content.

use super::{InputStamp, MAX_ENTRY, Results, feed, hex, read, write_ordinary};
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

    pub(super) fn keep_memo(&self, root: &Path, selector: &str, inputs: &[InputStamp]) {
        if self.memo_writes
            && let Ok(data) = serde_json::to_vec(inputs)
            && data.len() <= MAX_ENTRY
        {
            let _ = write_ordinary(&self.memo_path(root, selector), &data);
        }
    }

    pub(super) fn refresh_memo(
        &self,
        root: &Path,
        selector: &str,
        prior: &[InputStamp],
        current: &[InputStamp],
    ) {
        if prior
            .iter()
            .zip(current)
            .any(|(left, right)| !left.same_revision(right))
        {
            self.keep_memo(root, selector, current);
        }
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
            .join(format!("stat-{}.json", hex(&hash.finalize())))
    }
}
