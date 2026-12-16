//! Before a fresh run, remember a bounded sample of ignored output bytes.
//! A hint selects extra files to check. It never supplies a digest.
use fastgate_base::fs::inspect::{self, Identity};
use fastgate_cache::input::InputStamp;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

const FILES: usize = 512;
const BYTES: u64 = 8 << 20;

#[derive(Default)]
pub(in crate::verdict_cache) struct StartingOutputs {
    pub(in crate::verdict_cache) known: Option<BTreeSet<PathBuf>>,
    pub(in crate::verdict_cache) rewritten: BTreeSet<PathBuf>,
    pub(super) files: BTreeMap<PathBuf, (Identity, InputStamp)>,
    sampled: u64,
}

pub(super) fn ignored_root(ignored: &[PathBuf], path: &Path) -> bool {
    path.ancestors().any(|parent| {
        ignored
            .binary_search_by(|p| p.as_path().cmp(parent))
            .is_ok()
    })
}

impl StartingOutputs {
    pub(super) fn prior(&mut self, root: &Path, ignored: &[PathBuf], known: BTreeSet<PathBuf>) {
        for relative in &known {
            if ignored_root(ignored, relative) {
                self.capture(root, relative);
            }
        }
        self.known = Some(known);
    }

    pub(super) fn sample(&mut self, root: &Path, path: &Path, size: u64) {
        if self.files.len() >= FILES || size > BYTES - self.sampled {
            return;
        }
        let Ok(relative) = path.strip_prefix(root) else {
            return;
        };
        if !self.files.contains_key(relative) {
            self.sampled += size;
            self.capture(root, relative);
        }
    }

    fn capture(&mut self, root: &Path, relative: &Path) {
        if fastgate_base::forbidden(relative)
            || !matches!(inspect::regular(root, relative), Ok(true))
        {
            return;
        }
        let path = root.join(relative);
        if let Some(before) = Identity::of_plain_file(&path)
            && let Ok((stamp, Some(_))) = InputStamp::compiled_file(path.clone())
            && Identity::of_plain_file(&path).as_ref() == Some(&before)
        {
            fastgate_base::trace::record_files_hashed(1);
            self.files.insert(relative.to_owned(), (before, stamp));
        }
    }
}
