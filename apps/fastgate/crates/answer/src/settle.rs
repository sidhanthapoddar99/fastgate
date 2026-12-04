//! Test fixtures wait here until the clock has passed every ctime they made, because a guarded
//! read or a listing refuses an object that changed within the current clock tick. A fixture
//! that skips the wait fails whenever its writes and its first read share a tick.

use crate::{Coarse, Root, Stamp};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const BOUND: Duration = Duration::from_secs(10);

/// Waits until `base` and every object below it are settled. Links are stamped, never
/// followed. Panics when the clock has not passed some ctime within ten seconds.
pub(crate) fn settle_tree(base: &Path) {
    let root = Root::pin(base).unwrap();
    let deadline = Instant::now() + BOUND;
    wait_for(deadline, Path::new("."), || *root.stamp());
    for label in labels_below(base) {
        wait_for(deadline, &label, || root.stat(&label).unwrap());
    }
}

fn wait_for(deadline: Instant, label: &Path, stamp: impl Fn() -> Stamp) {
    while !stamp().settled(Coarse::now()) {
        assert!(
            Instant::now() < deadline,
            "the clock never passed the ctime of {}",
            label.display()
        );
        std::thread::yield_now();
    }
}

fn labels_below(base: &Path) -> Vec<PathBuf> {
    let mut labels = Vec::new();
    let mut pending = vec![PathBuf::new()];
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(base.join(&folder)).unwrap() {
            let entry = entry.unwrap();
            let label = folder.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                pending.push(label.clone());
            }
            labels.push(label);
        }
    }
    labels
}
