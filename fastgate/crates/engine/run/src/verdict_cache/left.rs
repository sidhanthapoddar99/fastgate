//! What a person is told when a fresh run left ignored inputs behind.

use crate::process::redact::Redactor;
use fastgate_cache::declared::{Created, FoundFiles};
use fastgate_workspace::config::FastIgnore;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// How many files the text names before it counts the rest.
const NAMED: usize = 5;
/// How many folders with changed files it names before it counts the rest. Each one it leaves out can
/// cost another run that stores no pass.
const FOLDERS: usize = 32;

/// The warning for the counted ignored files that appeared while `target` ran: `appeared`, which
/// no config says it writes and whose first entry may have a hint, and `written`, which its config says it
/// writes. None when none appeared. Only when every file is one it writes does the text promise
/// that the run after the next reuses the pass, because a file no line declares may differ again.
pub(super) fn left_behind(
    target: &str,
    appeared: &FoundFiles,
    rules: &FastIgnore,
    written: &FoundFiles,
    created: Created,
    redactor: &Redactor,
) -> Option<String> {
    let mut found = Vec::new();
    if !appeared.is_empty() {
        found.push(format!(
            "{} appeared, which Git does not track and its pass counts",
            names(appeared, redactor)
        ));
    }
    if !written.is_empty() {
        found.push(format!(
            "{} appeared, which its config says it writes",
            names(written, redactor)
        ));
    }
    if found.is_empty() {
        return None;
    }
    let mut text = format!("While `{target}` ran, {}. ", found.join(", and "));
    if created == Created::NewFolder {
        text.push_str("An input appeared in a new folder, so no pass is stored");
    } else {
        text.push_str(&format!(
            "The pass is stored as the files were before the run, so the next run counts them and starts `{target}` again"
        ));
    }
    if appeared.is_empty() {
        text.push_str(&format!(
            ". As `{target}` writes them, the run after that reuses the pass"
        ));
    }
    if let Some(first) = appeared.files.first()
        && redactor.visible_ignored(first).is_some()
        && let Some(hint) = rules.hint(first)
    {
        text.push_str(". ");
        text.push_str(&hint);
    }
    Some(text)
}

/// The `folders` in which files changed too, beside the one of `first`, which is told by its own name.
/// A folder inside another one of them adds nothing, and a protected one is not told.
pub(super) fn other_folders(
    first: &str,
    folders: &BTreeSet<PathBuf>,
    redactor: &Redactor,
) -> String {
    let own = Path::new(first).parent();
    // A folder comes before what lies in it.
    let mut outer: Vec<&PathBuf> = Vec::new();
    for folder in folders {
        if !outer.iter().any(|known| folder.starts_with(known)) {
            outer.push(folder);
        }
    }
    let others = outer.iter().filter(|folder| own != Some(folder.as_path()));
    let shown = others.filter_map(|folder| redactor.visible_ignored(folder));
    let mut shown: Vec<_> = shown.map(|folder| format!("`{folder}`")).collect();
    let more = shown.len().saturating_sub(FOLDERS);
    shown.truncate(FOLDERS);
    match (more, shown.split_last()) {
        (0, Some((last, before))) if !before.is_empty() => {
            format!("{} and {last}", before.join(", "))
        }
        (0, _) => shown.concat(),
        (1, _) => format!("{} and 1 more folder", shown.join(", ")),
        (n, _) => format!("{} and {n} more folders", shown.join(", ")),
    }
}

/// The first files of `found` by name, and how many more there are.
fn names(found: &FoundFiles, redactor: &Redactor) -> String {
    let mut shown = Vec::new();
    let first = found.files.iter().take(NAMED);
    let count = first.len();
    shown.extend(
        first
            .filter_map(|path| redactor.visible_ignored(path))
            .map(|path| format!("`{path}`")),
    );
    match count - shown.len() {
        0 => (),
        1 => shown.push("1 protected ignored file".into()),
        n => shown.push(format!("{n} protected ignored files")),
    }
    match (found.count() - count, shown.split_last()) {
        (_, None) => String::new(),
        (0, Some((last, []))) => last.clone(),
        (0, Some((last, before))) => format!("{} and {last}", before.join(", ")),
        (1, _) => format!("{} and 1 more file", shown.join(", ")),
        (more, _) => format!("{} and {more} more files", shown.join(", ")),
    }
}

#[cfg(test)]
mod tests;
