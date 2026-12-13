//! The stamps of the inputs that the checkout's index does not hold, such as compilers and other
//! tools. Each checkout keeps one set for all its targets. A hint only saves reading a file again,
//! and cannot supply a pass.

use super::{Results, read, write_ordinary};
use crate::declared::{Hints, RunInputs};
use crate::input::InputStamp;
use std::path::Path;

/// The most stamps one checkout keeps. Past it only the latest run's stay, so tools that moved on
/// cannot grow the set without end.
const MOST: usize = 4_000;

impl Results {
    pub fn hints(&self, root: &Path) -> Hints {
        let kept = read::<Vec<InputStamp>>(&self.memo_path(root, NAME)).unwrap_or_default();
        kept.into_iter().map(keyed).collect()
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
        let stamps = stamps.filter(|stamp| stamp.vouches()).cloned().map(keyed);
        let now: Hints = stamps.collect();
        let same = |(key, stamp): (&_, &InputStamp)| {
            known.get(key).is_some_and(|known| known.same_file(stamp))
        };
        if now.iter().all(same) {
            return None;
        }
        let mut kept = known.clone();
        kept.extend(now.clone());
        if kept.len() > MOST {
            kept = now;
        }
        let stamps: Vec<&InputStamp> = kept.values().collect();
        if let Ok(bytes) = serde_json::to_vec(&stamps) {
            // Without the hints the next run reads the files again.
            let _ = write_ordinary(&self.memo_path(root, NAME), &bytes);
        }
        Some(kept)
    }
}

const NAME: &str = "stamps beside the index v1";

fn keyed(stamp: InputStamp) -> (crate::declared::HintKey, InputStamp) {
    let (path, kind) = stamp.key();
    ((path.to_owned(), kind), stamp)
}
