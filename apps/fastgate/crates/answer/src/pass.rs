//! The stat pass: one stamp per label, spread over threads, in the labels' order.

use crate::root::Parents;
use crate::{Refused, Root, Stamp};
use std::{panic, path::Path, thread};

/// Stamps every label below `root` on up to `threads` threads and gives the results in the
/// labels' order, each refusal in its label's place. Each thread takes one contiguous run of
/// labels, so labels listed folder by folder open each folder about once.
pub fn stat_pass<L>(root: &Root, labels: &[L], threads: usize) -> Vec<Result<Stamp, Refused>>
where
    L: AsRef<Path> + Sync,
{
    if labels.is_empty() {
        return Vec::new();
    }
    let threads = threads.clamp(1, labels.len());
    if threads == 1 {
        return stamp_run(root, labels);
    }
    let run = labels.len().div_ceil(threads);
    thread::scope(|scope| {
        let workers: Vec<_> = labels
            .chunks(run)
            .map(|part| scope.spawn(move || stamp_run(root, part)))
            .collect();
        workers
            .into_iter()
            .flat_map(|worker| {
                worker
                    .join()
                    .unwrap_or_else(|why| panic::resume_unwind(why))
            })
            .collect()
    })
}

fn stamp_run<L: AsRef<Path>>(root: &Root, labels: &[L]) -> Vec<Result<Stamp, Refused>> {
    let mut parents = Parents::new(root);
    labels
        .iter()
        .map(|label| parents.stamp(label.as_ref()))
        .collect()
}
