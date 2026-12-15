//! Whether a `reads` glob matches a file on disk, for a glob that matches no tracked file.

use super::Globs;
use std::path::Path;

/// How many entries the walk reads before it stops, which counts as no match.
const ENTRIES: usize = 50_000;

/// Whether a file or a link in the project's folder at `root` matches `glob`, such as build output
/// that Git ignores and a test reads. The walk starts at the folder the glob names before its first
/// sign, goes only where the glob may match, follows no link, and stops at the first match. Past
/// [`ENTRIES`] it stops too and counts no match, so the check names the glob rather than pass it
/// unseen.
pub(super) fn on_disk(root: &Path, glob: &str) -> bool {
    let Ok(globs) = Globs::new(&[glob]) else {
        return false;
    };
    let fixed = glob
        .find(['*', '?', '[', '{', '\\'])
        .map_or(glob, |end| &glob[..end]);
    let mut folders = vec![fixed.rfind('/').map_or("", |at| &fixed[..at]).to_owned()];
    let mut left = ENTRIES;
    while let Some(folder) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(root.join(&folder)) else {
            continue;
        };
        for entry in entries.flatten() {
            let Some(rest) = left.checked_sub(1) else {
                return false;
            };
            left = rest;
            let (Some(name), Ok(kind)) = (
                entry.file_name().to_str().map(str::to_owned),
                entry.file_type(),
            ) else {
                continue;
            };
            let path = if folder.is_empty() {
                name
            } else {
                format!("{folder}/{name}")
            };
            if kind.is_dir() {
                folders.extend(globs.reaches(&path).then_some(path));
            } else if globs.matches(&path) {
                return true;
            }
        }
    }
    false
}
