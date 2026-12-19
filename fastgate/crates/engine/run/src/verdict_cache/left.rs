//! What a person is told when a fresh run stored its pass and left ignored files that the pass
//! counts: the pass holds them as they were before the run, so the next look counts the new ones
//! and the next run starts the target again.

use crate::process::redact::Redactor;
use fastgate_cache::declared::FoundFiles;
use std::path::Path;

/// How many files the text names before it counts the rest.
const NAMED: usize = 5;

/// The warning for the counted ignored files that appeared while `target` ran: `appeared`, which
/// no config says it writes and which `exclude` leaves out, and `written`, which its config says it
/// writes. None when none appeared. Only when every file is one it writes does the text promise
/// that the run after the next reuses the pass, because a file no line declares may differ again.
pub(super) fn left_behind(
    target: &str,
    appeared: &FoundFiles,
    exclude: Option<&str>,
    written: &FoundFiles,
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
    let mut text = format!(
        "While `{target}` ran, {}. The pass is stored as the files were before the run, so the \
         next run counts them and starts `{target}` again",
        found.join(", and ")
    );
    if appeared.is_empty() {
        text.push_str(&format!(
            ". As `{target}` writes them, the run after that reuses the pass"
        ));
    }
    if let Some(first) = appeared.files.first()
        && redactor.visible_ignored(first).is_some()
        && let Some(name) = exclude.and_then(|name| redactor.visible_ignored(Path::new(name)))
    {
        text.push_str(&format!(
            ". If no test reads what a run leaves there, add `{name}` to `[cache] exclude`"
        ));
    }
    Some(text)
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
