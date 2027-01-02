//! What a run says of a target that no stored pass answers: which parts of its key changed since
//! this checkout's last run of it or, when none is on record, how the last run in another worktree
//! of the repository differs. Only such a target costs the second question.

use super::Run;
use fastgate_base::no_pass::{NONE, ONE_PASS};
use fastgate_base::path::canonical;
use fastgate_cache::graph::Reply;
use fastgate_cache::ordinary::{ChangedEnvironment, VerdictDiff, VerdictKey, VerdictNote};
use std::path::PathBuf;

/// How the reason begins when no stored pass has the target's key.
pub const NO_MATCH: &str = "there is no matching verified pass";
/// What it says when this checkout has no run of the target on record.
pub const NONE_HERE: &str = "no earlier run of it is recorded in this checkout";
/// How it begins for a run that checks a pass.
pub(super) const CHECKS: &str = "a fresh run was selected to verify a matching pass";
/// What stands before the words of the last note, and instead of them.
const NOTED: &str = "its last run that ended in this checkout noted";
const NOTHING_NOTED: &str = "its last run that ended in this checkout noted no reason";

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
                let words = changed(&diff).or_else(|| missed.then(|| note_last(note, &diff.why)));
                if missed {
                    note.previous = diff.previous;
                }
                note.changed = diff.parts;
                note.changed_environment = diff.environment;
                note.changed_search_path = diff.search_path;
                note.ignored_pass = diff.ignored_pass;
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
            note.changed_search_path = diff.search_path;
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

/// Says in `note` why the pass of `of` does not count, by the `reply` of the graph. `build` says it
/// of a pass from another build.
pub(super) fn say_unused(note: &mut VerdictNote, (of, build): (&str, Option<&str>), reply: Reply) {
    let stopped = reply.was_stopped();
    let Some(why) = reply.reason(build) else {
        return;
    };
    if note.compared_with.is_some() {
        note.why.push_str(&format!(". {why}"));
        return;
    }
    let last = &note.last_why;
    note.why = match stopped {
        true if !last.is_empty() => {
            format!("{NONE}{of} over the same inputs, and {NOTED}: {last}")
        }
        true => format!("{NONE}{of} over the same inputs: {why}"),
        false => format!("{ONE_PASS}{of} was not used: {why}"),
    };
}

/// Keeps in `note` what the last note, `why`, says of the end of its run. Nothing that counts changed
/// since, so that is all that anybody knows of the missing pass. Gives the words for it.
fn note_last(note: &mut VerdictNote, why: &str) -> String {
    note.last_why = ending(why).unwrap_or_default();
    match note.last_why.is_empty() {
        true => NOTHING_NOTED.to_owned(),
        false => format!("{NOTED}: {}", note.last_why),
    }
}

/// What the reason `why` of an earlier run says of its end, in one sentence. A run that looked for a
/// pass says first why it ran. No sentence ends within the words given here, so a note that quotes
/// them is cut at the right place too.
fn ending(why: &str) -> Option<String> {
    let looked = [NO_MATCH, ONE_PASS, NONE, CHECKS];
    let end = match looked.iter().any(|start| why.starts_with(start)) {
        true => why.split_once(". ")?.1,
        false => why,
    };
    let (first, more) = end.split_once('\n').unwrap_or((end, ""));
    let mut sentences = first.trim_end_matches(['.', ':']).split(". ");
    let mut words = sentences.next().filter(|it| !it.is_empty())?.to_owned();
    // The lines to copy are in the note that offers them, and a run that needs them offers them again.
    for next in sentences.take_while(|_| more.is_empty()) {
        words.push_str("; ");
        words.push_str(&within(next));
    }
    Some(words)
}

/// A sentence as it stands within another one: a word begins small, but not a code such as `FG6038`.
fn within(sentence: &str) -> String {
    let mut all = sentence.chars();
    let (first, rest) = (all.next(), all.as_str());
    let first = first.filter(|_| !rest.starts_with(char::is_uppercase));
    first.map_or_else(
        || sentence.to_owned(),
        |it| it.to_lowercase().chain(rest.chars()).collect(),
    )
}

/// A search folder can affect a lookup inside a script that the check never names.
/// Report only executables the run actually found in a newly added folder.
pub(super) fn search_reason(note: &mut VerdictNote, before: &super::Snapshot) {
    use fastgate_cache::input::InputKind;
    if !note.changed.iter().any(|part| part == "tools") {
        return;
    }
    let added = &note.changed_search_path.added;
    let program = before.inputs().stamps().iter().find_map(|stamp| {
        let (path, kind) = stamp.key();
        if kind != InputKind::Executable {
            return None;
        }
        let parent = path.parent()?.to_str()?;
        if !added.iter().any(|folder| folder == parent) {
            return None;
        }
        path.file_name()?.to_str()
    });
    if let Some(name) = program {
        note.why.push_str(&format!(
            ". program changed: `{}` is in the added folder",
            name.escape_debug()
        ));
    }
}

/// Expand the changed groups without disturbing the rest of the decision.
pub(super) fn explain(note: &mut VerdictNote, details: fastgate_cache::ordinary::changes::Changes) {
    if details.changed_files.is_none() && details.changed_tool.is_none() {
        return;
    }
    let groups = note
        .changed
        .iter()
        .filter(|name| name.as_str() != "environment");
    let names: Vec<_> = groups.map(String::as_str).collect();
    let before = format!("(changed: {}", names.join(", "));
    let words = names.iter().map(|part| details.group(part));
    let after = format!("(changed: {}", words.collect::<Vec<_>>().join(", "));
    note.why = note.why.replacen(&before, &after, 1);
    note.details = details;
}

/// What changed since this checkout's last run, or `None` when nothing that counts did.
fn changed(diff: &VerdictDiff) -> Option<String> {
    let parts: Vec<_> = named(diff).collect();
    let parts = (!parts.is_empty()).then(|| format!("changed: {}", parts.join(", ")));
    let words: Vec<_> = parts
        .into_iter()
        .chain(diff.environment.describe())
        .chain(diff.search_path.words())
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
    let all = match parts.is_empty() {
        true => last,
        false => format!("{} and {last}", parts.join(", ")),
    };
    Some(match diff.search_path.words() {
        Some(folders) => format!("{all}; {folders}"),
        None => all,
    })
}

/// The changed parts beside the environment, whose variables have names of their own.
fn named(diff: &VerdictDiff) -> impl Iterator<Item = &str> {
    let parts = diff.parts.iter().map(String::as_str);
    parts.filter(|part| *part != "environment")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_end_of_a_note_is_one_sentence_and_holds_its_next_step() {
        let ended = |why: &str| ending(why).unwrap_or_default();
        let image =
            "the target runs, because the image `x` is not on this computer. Pull or build it";
        let quoted =
            "the target runs, because the image `x` is not on this computer; pull or build it";
        assert_eq!(ended(image), quoted);
        let missed = format!("{NO_MATCH} (changed: files). `x` changed during the command");
        assert_eq!(ended(&missed), "`x` changed during the command");
        let again = format!("{NO_MATCH} ({NOTED}: {quoted}). a verified pass was stored");
        assert_eq!(ended(&again), "a verified pass was stored");
        let lines =
            format!("{ONE_PASS} was not used: old. `x` changed. Commit these lines:\nwrites: [x]");
        assert_eq!(ended(&lines), "`x` changed");
        let coded = format!("{CHECKS}. it failed. FG6038 says more.");
        assert_eq!(ended(&coded), "it failed; FG6038 says more");
        for nothing in [
            "",
            NO_MATCH,
            &format!("{NONE} over the same inputs: it was stopped"),
        ] {
            assert_eq!(ending(nothing), None, "{nothing}");
        }
    }
}
