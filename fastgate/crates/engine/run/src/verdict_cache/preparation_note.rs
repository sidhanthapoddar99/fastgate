//! Turn a full comparison into a small report before passing it to workers.

use super::cargo_advice;

use crate::process::redact::Redactor;
use fastgate_cache::ordinary::{PreparationChange, PreparationOutcome, Unverified};
use fastgate_workspace::{config::Loaded, git::Repo};
use std::path::PathBuf;

/// Only current paths can be shown. Count removals without their old names.
pub fn change(
    step: &str,
    outcome: PreparationOutcome,
    current: impl IntoIterator<Item = PathBuf>,
    removed: usize,
    redactor: &Redactor,
    project: Option<(&Loaded, &Repo)>,
) -> PreparationChange {
    let mut paths = Vec::new();
    let mut protected = 0;
    let mut count = removed;
    for path in current {
        count += 1;
        match redactor.visible_ignored(&path) {
            Some(name) if name.len() <= 512 => {
                if paths.len() < 3 {
                    paths.push(name);
                }
            }
            _ => protected += 1,
        }
    }
    let mut note = PreparationChange {
        step: redactor.apply(step),
        outcome,
        count,
        paths,
        protected,
        removed,
        remedy:
            "Leave files that are already right untouched. Write temporary files under FASTGATE_RUN_DIR."
                .into(),
        unverified: Vec::new(),
        unverified_count: 0,
        unnamed: None,
    };
    if outcome != PreparationOutcome::Unproven
        && let Some((loaded, repo)) = project
    {
        cargo_advice::advise(&mut note, loaded, repo, redactor);
    }
    note
}

/// Name the first consumers whose look gave no revision, and why, and count them all.
pub fn unverified<'a>(
    note: &mut PreparationChange,
    lacking: impl IntoIterator<Item = (&'a str, String)>,
    redactor: &Redactor,
) {
    for (target, why) in lacking {
        note.unverified_count += 1;
        if note.unverified.len() < 3 {
            note.unverified.push(Unverified {
                target: redactor.apply(target),
                why: redactor.apply(&why),
            });
        }
    }
}

/// Name other scheduled targets as places to investigate, without
/// attributing the change to the recipe or to any particular target.
pub fn overlap<'a>(
    note: &mut PreparationChange,
    names: impl Iterator<Item = &'a str>,
    redactor: &Redactor,
    when: &str,
) {
    let peers = names
        .take(3)
        .map(|name| format!("`{}`", redactor.apply(name).escape_debug()))
        .collect::<Vec<_>>();
    if !peers.is_empty() {
        note.remedy.push_str(&format!(
            " Other targets active {when} include {}. Check for concurrent writes.",
            peers.join(", ")
        ));
    }
}

/// A new folder Git ignores made the handoff stop: name it and the targets active since the
/// preparation that could have made it, without saying any did, and give the `.fastignore` advice
/// for it, in place of the advice to look for concurrent writes.
pub fn new_ignored_folder<'a>(
    note: &mut PreparationChange,
    (folder, hint): (&str, &str),
    peers: impl Iterator<Item = &'a str>,
    redactor: &Redactor,
) {
    let peers = peers
        .take(3)
        .map(|name| format!("`{}`", redactor.apply(name).escape_debug()))
        .collect::<Vec<_>>();
    let made = match peers.as_slice() {
        [] => String::new(),
        [one] => format!(", which {one}, active since preparation, may have made"),
        many => format!(
            ", which a target active since preparation, such as {}, may have made",
            many.join(" or ")
        ),
    };
    note.remedy.push_str(&format!(
        " `{}` is a new folder Git ignores{made}. {hint}",
        folder.escape_debug()
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preparation_notes_count_removals_and_protected_paths_without_retaining_names() {
        let mask = Redactor::from_vars([("ACCESS_TOKEN", "hidden-key")]);
        let current = ["a", "b", "hidden-key.txt", ".env.fixture", "c", "d"];
        let note = change(
            "stage",
            PreparationOutcome::Blocked,
            current.map(PathBuf::from),
            2,
            &mask,
            None,
        );
        assert_eq!(note.count, 8);
        assert_eq!(note.protected, 2);
        assert_eq!(note.removed, 2);
        assert_eq!(note.paths, ["a", "b", "c"]);
        let json = serde_json::to_string(&note).unwrap();
        let message = note.message();
        for secret in ["hidden-key", ".env.fixture"] {
            assert!(!json.contains(secret));
            assert!(!message.contains(secret));
        }
        assert!(message.contains("2 removed"));
        assert!(message.contains("2 protected"));
        assert!(message.contains("untouched"));
    }
}
