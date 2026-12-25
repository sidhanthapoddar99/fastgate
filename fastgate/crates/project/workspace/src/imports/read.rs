//! The bytes for a scan. A scan itself opens no file.

use std::collections::BTreeMap;
use std::path::Path;

/// The most bytes that one look at a project reads.
const MOST: usize = 64 << 20;
/// The most bytes of one file.
const ONE: usize = 4 << 20;

/// The bytes of each of `names`, files below `root`, that a scan `reads`, or `None` when there are
/// too many.
pub fn contents<'n>(
    root: &Path,
    names: impl IntoIterator<Item = &'n String>,
    reads: fn(&str) -> bool,
) -> Option<BTreeMap<&'n str, Vec<u8>>> {
    let mut left = MOST;
    let mut bytes = BTreeMap::new();
    for path in names.into_iter().filter(|path| reads(path)) {
        // A link or a file that is no text is left out, and then its readers count as unknown.
        let read = fastgate_base::fs::regular::read(&root.join(path), left.min(ONE));
        if let Ok(Some(content)) = read {
            left = left.checked_sub(content.len())?;
            bytes.insert(path.as_str(), content);
        }
    }
    Some(bytes)
}
