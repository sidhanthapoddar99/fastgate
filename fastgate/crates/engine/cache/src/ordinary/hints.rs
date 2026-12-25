//! The stamps of the inputs that the checkout's index does not hold, such as compilers and other
//! tools. Each checkout keeps one set for all its targets, and one of the files that results in the
//! run graph rest on. A hint only saves reading a file again, and cannot supply a pass.

use super::{Results, read, write_ordinary};
use crate::declared::{Hints, RunInputs};
use crate::input::InputStamp;
use std::path::Path;

/// One set of stamps that a checkout keeps.
struct Set {
    name: &'static str,
    /// The most stamps in it. Past them only the latest run's stay, so tools that moved on cannot grow
    /// the set without end.
    most: usize,
}

const BESIDE_THE_INDEX: Set = Set {
    name: "stamps beside the index v1",
    most: 4_000,
};
/// A build can read every file of its dependencies.
const BESIDE_THE_WORK: Set = Set {
    name: "stamps beside the work v1",
    most: 40_000,
};

impl Results {
    pub fn hints(&self, root: &Path) -> Hints {
        self.kept(root, &BESIDE_THE_INDEX)
    }

    /// `known`, what [`Results::hints`] gave, with the stamps of `inputs`. They are written and
    /// given only when one of them is new.
    pub fn keep_hints<'a>(
        &self,
        root: &Path,
        known: &Hints,
        inputs: impl Iterator<Item = &'a RunInputs>,
    ) -> Option<Hints> {
        let stamps = inputs.flat_map(RunInputs::stamps);
        self.keep(root, known, stamps, &BESIDE_THE_INDEX)
    }

    /// The stamps of the files that results in the run graph rest on beside their work.
    pub(crate) fn hints_beside(&self, root: &Path) -> Hints {
        self.kept(root, &BESIDE_THE_WORK)
    }

    /// As [`Results::keep_hints`], for what [`Results::hints_beside`] gave.
    pub(crate) fn keep_hints_beside<'a>(
        &self,
        root: &Path,
        known: &Hints,
        stamps: impl Iterator<Item = &'a InputStamp>,
    ) -> Option<Hints> {
        self.keep(root, known, stamps, &BESIDE_THE_WORK)
    }

    fn kept(&self, root: &Path, set: &Set) -> Hints {
        let kept = read::<Vec<InputStamp>>(&self.memo_path(root, set.name)).hint();
        kept.into_iter().flatten().map(keyed).collect()
    }

    fn keep<'a>(
        &self,
        root: &Path,
        known: &Hints,
        stamps: impl Iterator<Item = &'a InputStamp>,
        set: &Set,
    ) -> Option<Hints> {
        let stamps = stamps.filter(|stamp| stamp.vouches());
        let now: Hints = stamps.cloned().map(keyed).collect();
        let same = |(key, stamp): (&_, &InputStamp)| {
            known.get(key).is_some_and(|known| known.same_file(stamp))
        };
        if now.iter().all(same) {
            return None;
        }
        let mut kept = known.clone();
        kept.extend(now.clone());
        if kept.len() > set.most {
            kept = now;
        }
        let stamps: Vec<&InputStamp> = kept.values().collect();
        if let Ok(bytes) = serde_json::to_vec(&stamps) {
            // Without the hints the next run reads the files again.
            let _ = write_ordinary(&self.memo_path(root, set.name), &bytes);
        }
        Some(kept)
    }
}

fn keyed(stamp: InputStamp) -> (crate::declared::HintKey, InputStamp) {
    let (path, kind) = stamp.key();
    ((path.to_owned(), kind), stamp)
}
