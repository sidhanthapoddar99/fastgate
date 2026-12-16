//! The `rewrites` line offered beside a refusal for files a run wrote again, so one run names
//! every such file at once. A folder that holds one of them gets the file itself, and a folder
//! that holds more gets every file in it. The line names a few folders and counts the rest.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// How many folders the line names before it counts the rest.
const FOLDERS: usize = 8;

/// The line to commit, and a sentence that says a wider glob is accepted too.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Rewrites {
    pub(super) line: String,
    pub(super) note: Option<String>,
}

/// The line for `files`, relative to the checkout's top. Only those in the project's folder
/// `prefix` can be named, by their path from it. `more` files lie past the ones given. None when
/// no file lies in the project.
pub(super) fn rewrites<'a>(
    prefix: &Path,
    files: impl IntoIterator<Item = &'a Path>,
    more: usize,
) -> Option<Rewrites> {
    let mut folders: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for file in files {
        let own = file.strip_prefix(prefix).ok();
        let Some(own) = own.and_then(fastgate_base::path::slashes) else {
            continue;
        };
        let folder = own.rsplit_once('/').map_or("", |(folder, _)| folder);
        folders.entry(folder.to_owned()).or_default().insert(own);
    }
    let named = folders
        .iter()
        .take(FOLDERS)
        .map(|(folder, files)| entry(folder, files));
    // A JSON string is a TOML basic string with the same escapes.
    let named = named.filter_map(|entry| serde_json::to_string(&entry).ok());
    let named: Vec<String> = named.collect();
    if named.is_empty() {
        return None;
    }
    let mut line = format!("rewrites = [{}]", named.join(", "));
    let left = [
        (folders.len().saturating_sub(FOLDERS), "folder"),
        (more, "file"),
    ];
    let left = left.into_iter().filter(|(count, _)| *count > 0);
    let left: Vec<String> = left.map(|(count, what)| counted(count, what)).collect();
    if !left.is_empty() {
        line.push_str(&format!("  # and {}", left.join(" and ")));
    }
    let wider = folders.keys().find(|folder| !folder.is_empty());
    let note = wider.map(|folder| format!("A glob such as `{folder}/**` is accepted too"));
    Some(Rewrites { line, note })
}

/// The one file of a folder, or a glob of every file in it.
fn entry(folder: &str, files: &BTreeSet<String>) -> String {
    match (files.len(), folder) {
        (1, _) => files.first().cloned().unwrap_or_default(),
        (_, "") => "*".to_owned(),
        _ => format!("{folder}/*"),
    }
}

fn counted(count: usize, what: &str) -> String {
    match count {
        1 => format!("1 more {what}"),
        n => format!("{n} more {what}s"),
    }
}

#[cfg(test)]
mod tests;
