//! What a project ignores of its warnings and suggestions: what its own file names, and what the
//! home's store says of the entries that hold for this computer alone.

use fastgate_analytics::insights::track::{Source, Status, Tracked, parts, source};
use fastgate_diag::{Ignored, level};
use fastgate_workspace::config::{Find, IgnoreList, find};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The main folder of the project that `worktree` lies in. `None` when it is gone.
pub fn root_at(worktree: &Path) -> Option<PathBuf> {
    let found = worktree
        .is_dir()
        .then(|| find(&Find::Upward(worktree.to_owned())));
    found?.ok().map(|(root, _)| root)
}

/// What the project there ignores. One that cannot be read ignores nothing, so every warning shows.
pub(crate) fn listed_at(worktree: Option<&Path>) -> IgnoreList {
    let root = worktree.and_then(root_at);
    let list = root.and_then(|root| IgnoreList::read(&root).ok());
    list.unwrap_or_default()
}

/// `entries` of a project as they stand with its file, and an entry for each whole kind that only
/// the file names.
pub fn with_list(entries: Vec<Tracked>, list: &IgnoreList) -> Vec<Tracked> {
    let here = Kinds::of(&entries);
    let entries = entries.into_iter().map(|one| stands(one, &here, list));
    let mut all: Vec<Tracked> = entries.collect();
    for (code, entry) in list.entries().filter(|(name, _)| is_code(name)) {
        let kind = Tracked::kind(code, entry.ignored.clone());
        if all.iter().all(|one| one.key != kind.key) {
            all.push(kind);
        }
    }
    all
}

/// The whole kinds that are ignored on this computer, by their FG code.
struct Kinds(BTreeMap<String, Ignored>);

impl Kinds {
    fn of(entries: &[Tracked]) -> Self {
        let kinds = entries
            .iter()
            .filter(|one| source(&one.key) == Some(Source::Code) && one.status == Status::Ignored);
        let named = kinds.filter_map(|one| {
            let code = parts(&one.key)?.code.to_owned();
            Some((code, one.ignored.clone()?))
        });
        Self(named.collect())
    }
}

fn stands(entry: Tracked, here: &Kinds, list: &IgnoreList) -> Tracked {
    let Some(code) = parts(&entry.key).map(|parts| parts.code) else {
        return entry;
    };
    let ignored = list.of(&entry.id(), code).or_else(|| here.0.get(code));
    match ignored.filter(|_| level::always_shown(code).is_none()) {
        Some(ignored) => {
            let ignored = ignored.clone();
            entry.ignored_by(ignored)
        }
        None => entry,
    }
}

fn is_code(name: &str) -> bool {
    fastgate_diag::codes::find(name).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_analytics::insights::track::{WARNING, key_of};
    use fastgate_workspace::config::IgnoredEntry;

    fn ignored(reason: &str) -> Ignored {
        Ignored {
            reason: reason.into(),
            by: None,
            on: "2027-01-01".into(),
            cost: None,
        }
    }

    fn named(reason: &str) -> IgnoredEntry {
        IgnoredEntry {
            code: None,
            about: None,
            ignored: ignored(reason),
        }
    }

    fn warning(code: &str, about: &str) -> Tracked {
        Tracked::new(key_of(code, WARNING, "", Some(about)), 1)
    }

    /// Why each is ignored, and nothing for one that is not.
    fn reasons(all: &[Tracked]) -> Vec<&str> {
        let mut reasons = Vec::new();
        for one in all {
            let ignored = one.ignored.as_ref().filter(|_| one.shown() == "ignored");
            reasons.push(ignored.map_or("", |ignored| ignored.reason.as_str()));
        }
        reasons
    }

    #[test]
    fn the_projects_file_ignores_one_entry_or_a_whole_kind() {
        let (one, other) = (warning("FG2044", "a.py"), warning("FG2044", "b.py"));
        let mut list = IgnoreList::default();
        list.put(&one.id(), named("the one"));
        let entries = vec![one, other, warning("FG2051", "x")];
        assert_eq!(
            reasons(&with_list(entries.clone(), &list)),
            ["the one", "", ""]
        );
        list.put("FG2044", named("the kind"));
        let all = with_list(entries, &list);
        assert_eq!(reasons(&all), ["the one", "the kind", "", "the kind"]);
    }

    /// A warning that a result cannot be trusted shows whatever the file says, because somebody can
    /// write the file by hand.
    #[test]
    fn a_doubtful_result_is_shown_whatever_the_file_says() {
        let entry = warning("FG2058", "");
        let mut list = IgnoreList::default();
        list.put(&entry.id(), named("no"));
        list.put("FG2058", named("no"));
        assert_eq!(with_list(vec![entry], &list)[0].shown(), "not-started");
    }

    #[test]
    fn a_kind_that_this_computer_ignores_counts_without_the_file() {
        let kind = Tracked::kind("FG8036", ignored("small disk"));
        let all = with_list(vec![kind, warning("FG8036", "x")], &IgnoreList::default());
        assert_eq!(reasons(&all), ["small disk", "small disk"]);
    }
}
