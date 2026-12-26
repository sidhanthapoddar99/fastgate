//! What a run says of a target that no stored pass answers: which parts of its key changed since
//! this checkout's last run of it or, when none is on record, how the last run in another worktree
//! of the repository differs. Only such a target costs the second question.

use super::Run;
use fastgate_base::path::canonical;
use fastgate_cache::ordinary::{ChangedEnvironment, VerdictDiff, VerdictKey, VerdictNote};
use std::path::PathBuf;

/// How the reason begins when no stored pass has the target's key.
pub const NO_MATCH: &str = "there is no matching verified pass";
/// What it says when this checkout has no run of the target on record.
pub const NONE_HERE: &str = "no earlier run of it is recorded in this checkout";

/// Another worktree of the repository.
pub(super) struct Worktree {
    top: PathBuf,
    /// The project's folder in it.
    root: PathBuf,
    /// How a reason names it.
    name: String,
}

impl Run<'_> {
    /// Notes what `target` has that its last run did not. `keys` are those that a pass was looked
    /// for under. With `missed` no pass was found, and the reason of `note` says it too.
    pub(super) fn note_changes(
        &self,
        note: &mut VerdictNote,
        target: &str,
        keys: &[&VerdictKey],
        missed: bool,
    ) {
        if self.selecting {
            return;
        }
        let known = self.store.verdict_changes(&self.loaded.root, target, keys);
        let words = match known {
            Some(diff) => {
                let words = changed(&diff);
                note.changed = diff.parts;
                note.changed_environment = diff.environment;
                note.ignored_pass = diff.ignored_pass;
                note.last_why = diff.why;
                words
            }
            None if missed => Some(self.note_other(note, target, keys)),
            None => None,
        };
        if let Some(words) = words.filter(|_| missed) {
            note.why.push_str(&format!(" ({words})"));
        }
    }

    /// Notes how the last run in another worktree differs, for a target with no run on record here.
    fn note_other(&self, note: &mut VerdictNote, target: &str, keys: &[&VerdictKey]) -> String {
        let mut words = NONE_HERE.to_owned();
        let others = self.worktrees.get_or_init(|| self.other_worktrees());
        let roots = others.iter().map(|other| other.root.as_path());
        if let Some((place, diff)) = self.store.verdict_changes_elsewhere(roots, target, keys) {
            let other = &others[place];
            words.push_str(&format!(", and the last run in {} ", other.name));
            words.push_str(&match differences(&diff) {
                Some(differences) => format!("differs in {differences}"),
                None => "had the same inputs, but no pass of it counts here".to_owned(),
            });
            note.changed = diff.parts;
            note.changed_environment = diff.environment;
            note.ignored_pass = diff.ignored_pass;
            note.compared_with = Some(other.top.display().to_string());
        }
        words
    }

    /// The repository's other worktrees that hold the project. A list that Git cannot give leaves
    /// the comparison out, never the run.
    fn other_worktrees(&self) -> Vec<Worktree> {
        // Git makes this folder with the first linked worktree, so most repositories cost one look.
        if !self.common_git_dir.join("worktrees").is_dir() {
            return Vec::new();
        }
        let listed = self.place.repo.worktrees().unwrap_or_default();
        let main = listed.first().and_then(|main| canonical(main).ok());
        let others = listed.iter().filter_map(|top| {
            let root = canonical(top.join(&self.place.repo.prefix)).ok()?;
            let top = canonical(top).ok()?;
            let below = main.as_ref().and_then(|main| top.strip_prefix(main).ok());
            let name = match below {
                Some(below) if below.as_os_str().is_empty() => "the main worktree".to_owned(),
                below => format!("`{}`", below.unwrap_or(&top).display()),
            };
            (root != self.loaded.root).then_some(Worktree { top, root, name })
        });
        others.collect()
    }
}

/// What changed since this checkout's last run, or `None` when nothing that counts did.
fn changed(diff: &VerdictDiff) -> Option<String> {
    let parts: Vec<_> = named(diff).collect();
    let parts = (!parts.is_empty()).then(|| format!("changed: {}", parts.join(", ")));
    let words: Vec<_> = parts
        .into_iter()
        .chain(diff.environment.describe())
        .collect();
    (!words.is_empty()).then(|| words.join("; "))
}

/// The parts that differ from another worktree's, as `files, tools and the environment`.
fn differences(diff: &VerdictDiff) -> Option<String> {
    let environment = match &diff.environment {
        ChangedEnvironment::Unchanged => None,
        ChangedEnvironment::Unknown => Some("the environment".to_owned()),
        ChangedEnvironment::Names(names) => Some(match names.as_slice() {
            [name] => format!("the environment variable {name}"),
            names => format!("the environment variables {}", names.join(", ")),
        }),
    };
    let mut parts: Vec<_> = named(diff).map(str::to_owned).chain(environment).collect();
    let last = parts.pop()?;
    Some(match parts.is_empty() {
        true => last,
        false => format!("{} and {last}", parts.join(", ")),
    })
}

/// The changed parts beside the environment, whose variables have names of their own.
fn named(diff: &VerdictDiff) -> impl Iterator<Item = &str> {
    let parts = diff.parts.iter().map(String::as_str);
    parts.filter(|part| *part != "environment")
}
