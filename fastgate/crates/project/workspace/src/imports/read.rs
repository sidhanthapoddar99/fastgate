//! The bytes for a scan. A scan itself opens no file.

use fastgate_base::parallel::ordered;
use fastgate_base::threads::own_or_one;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// The most bytes that one look at a project reads.
const MOST: usize = 64 << 20;
/// The most bytes of one file.
const ONE: usize = 4 << 20;
/// Below this many files, reading on one thread beats spawning workers.
const PARALLEL_FROM: usize = 32;
const MOST_THREADS: usize = 8;

/// The bytes of each of `names`, files below `root`, that a scan `reads`, or `None` when there are
/// too many.
pub fn contents<'n>(
    root: &Path,
    names: impl IntoIterator<Item = &'n String>,
    reads: fn(&str) -> bool,
) -> Option<BTreeMap<&'n str, Vec<u8>>> {
    let wanted: Vec<&'n str> = names
        .into_iter()
        .map(String::as_str)
        .filter(|path| reads(path))
        .collect();
    if wanted.len() < PARALLEL_FROM {
        return read_serial(root, &wanted);
    }
    let total = AtomicUsize::new(0);
    let over = AtomicBool::new(false);
    let threads = own_or_one().min(MOST_THREADS);
    let chunks: Vec<&[&str]> = wanted
        .chunks(wanted.len().div_ceil(threads).max(1))
        .collect();
    let parts = ordered(&chunks, threads, |chunk| {
        let mut out = Vec::with_capacity(chunk.len());
        for &path in *chunk {
            if over.load(Ordering::Relaxed) {
                return None;
            }
            let used = total.load(Ordering::Relaxed);
            let Some(left) = MOST.checked_sub(used) else {
                over.store(true, Ordering::Relaxed);
                return None;
            };
            let read = fastgate_base::fs::regular::read(&root.join(path), left.min(ONE));
            if let Ok(Some(content)) = read {
                if total.fetch_add(content.len(), Ordering::Relaxed) + content.len() > MOST {
                    over.store(true, Ordering::Relaxed);
                    return None;
                }
                out.push((path, content));
            }
        }
        Some(out)
    });
    if over.load(Ordering::Relaxed) {
        return None;
    }
    let mut bytes = BTreeMap::new();
    for part in parts {
        for (path, content) in part?? {
            bytes.insert(path, content);
        }
    }
    Some(bytes)
}

fn read_serial<'n>(root: &Path, wanted: &[&'n str]) -> Option<BTreeMap<&'n str, Vec<u8>>> {
    let mut left = MOST;
    let mut bytes = BTreeMap::new();
    for &path in wanted {
        // A link or a file that is no text is left out, and then its readers count as unknown.
        let read = fastgate_base::fs::regular::read(&root.join(path), left.min(ONE));
        if let Ok(Some(content)) = read {
            left = left.checked_sub(content.len())?;
            bytes.insert(path, content);
        }
    }
    Some(bytes)
}
