//! What a person is told when a fresh run stored its pass and left ignored files that the pass
//! counts: the pass holds them as they were before the run, so the next look counts the new ones
//! and the next run starts the target again.

use fastgate_cache::declared::FoundFiles;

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
) -> Option<String> {
    let mut found = Vec::new();
    if !appeared.is_empty() {
        found.push(format!(
            "{} appeared, which Git does not track and its pass counts",
            names(appeared)
        ));
    }
    if !written.is_empty() {
        found.push(format!(
            "{} appeared, which its config says it writes",
            names(written)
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
    if let Some(name) = exclude.filter(|_| !appeared.is_empty()) {
        text.push_str(&format!(
            ". If no test reads what a run leaves there, add `{name}` to `[cache] exclude`"
        ));
    }
    Some(text)
}

/// The first files of `found` by name, and how many more there are.
fn names(found: &FoundFiles) -> String {
    let shown = found.files.iter().take(NAMED);
    let shown: Vec<String> = shown.map(|path| format!("`{}`", path.display())).collect();
    match (found.count() - shown.len(), shown.split_last()) {
        (_, None) => String::new(),
        (0, Some((last, []))) => last.clone(),
        (0, Some((last, before))) => format!("{} and {last}", before.join(", ")),
        (1, _) => format!("{} and 1 more file", shown.join(", ")),
        (more, _) => format!("{} and {more} more files", shown.join(", ")),
    }
}

#[cfg(test)]
mod tests;
