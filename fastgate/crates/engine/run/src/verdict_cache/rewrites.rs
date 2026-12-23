//! The `rewrites` line offered beside a refusal for files a run wrote again, so one run names
//! every such file at once. A few files are each named by their path. Past that, the files of a
//! folder fold into a glob of it only where Git lists no other file in that folder, so the line
//! never declares a file the run did not write again, and a file at the project's top is always
//! named itself. The line names all of them, because each one it leaves out costs another run that
//! stores no pass, and counts only what lies past a bound.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// How many files are each named by their path before a folder's files fold.
const EACH: usize = 8;
/// How many entries the line names before it counts the rest.
const ENTRIES: usize = 64;

/// The line to commit, and a sentence that says a wider glob is accepted too.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Rewrites {
    pub(super) line: String,
    pub(super) note: Option<String>,
}

/// The files put back, by the folder that holds them, relative to the project's folder.
type Folders = BTreeMap<String, BTreeSet<String>>;

/// The line for `files`, relative to the checkout's top. Only those in the project's folder
/// `prefix` can be named, by their path from it. `more` files lie past the ones given. `listed`
/// gives every file Git lists in the project, relative to its folder, or `None` when that is not
/// known; it is asked only when a folder is to be judged. None when no file lies in the project.
pub(super) fn rewrites<'a>(
    prefix: &Path,
    files: impl IntoIterator<Item = &'a Path>,
    more: usize,
    listed: impl FnOnce() -> Option<Vec<String>>,
) -> Option<Rewrites> {
    let folders = by_folder(prefix, files);
    let count: usize = folders.values().map(BTreeSet::len).sum();
    if count == 0 {
        return None;
    }
    let judged = folders.keys().any(|folder| !folder.is_empty());
    let others = judged.then(listed).flatten();
    let others = others.map(|listed| Others::of(&listed, &folders));
    let fold = count + more > EACH;
    let entries = folders
        .iter()
        .flat_map(|folder| entries(folder, fold, others.as_ref()));
    let line = line(&entries.collect::<Vec<_>>(), more);
    // Only a folder below which Git lists nothing else can be offered whole.
    let whole = folders.keys().find(|folder| {
        !folder.is_empty()
            && others
                .as_ref()
                .is_some_and(|others| !others.below.contains(*folder))
    });
    let note = whole.map(|folder| format!("A glob such as `{folder}/**` is accepted too"));
    Some(Rewrites { line, note })
}

fn by_folder<'a>(prefix: &Path, files: impl IntoIterator<Item = &'a Path>) -> Folders {
    let mut folders = Folders::new();
    for file in files {
        let own = file.strip_prefix(prefix).ok();
        let Some(own) = own.and_then(fastgate_base::path::slashes) else {
            continue;
        };
        let folder = own.rsplit_once('/').map_or("", |(folder, _)| folder);
        folders.entry(folder.to_owned()).or_default().insert(own);
    }
    folders
}

/// The folders of the files put back where Git lists another file: in the folder itself, and
/// anywhere below it.
struct Others {
    inside: BTreeSet<String>,
    below: BTreeSet<String>,
}

impl Others {
    fn of(listed: &[String], folders: &Folders) -> Self {
        let mut others = Self {
            inside: BTreeSet::new(),
            below: BTreeSet::new(),
        };
        let put_back = |name: &str| {
            let folder = name.rsplit_once('/').map_or("", |(folder, _)| folder);
            folders
                .get(folder)
                .is_some_and(|files| files.contains(name))
        };
        for name in listed.iter().filter(|name| !put_back(name)) {
            let mut at = name.as_str();
            let mut parent = true;
            while let Some((up, _)) = at.rsplit_once('/') {
                if folders.contains_key(up) {
                    if parent {
                        others.inside.insert(up.to_owned());
                    }
                    others.below.insert(up.to_owned());
                }
                (at, parent) = (up, false);
            }
        }
        others
    }
}

/// The entries for the files of one folder, each with whether it stands for a folder: each file
/// by its path, or, when `fold`, a glob of a folder of several files in which Git lists no other
/// file. A file at the project's top is always named itself, because a glob there would declare
/// every top-level file.
fn entries(
    (folder, files): (&String, &BTreeSet<String>),
    fold: bool,
    others: Option<&Others>,
) -> Vec<(String, bool)> {
    let alone = others.is_some_and(|others| !others.inside.contains(folder));
    if fold && alone && !folder.is_empty() && files.len() > 1 {
        return vec![(format!("{folder}/*"), true)];
    }
    files.iter().map(|file| (file.clone(), false)).collect()
}

/// The line that names the first entries and counts the folders and files past them.
fn line(entries: &[(String, bool)], more: usize) -> String {
    let (named, hidden) = entries.split_at(entries.len().min(ENTRIES));
    // A JSON string is a TOML basic string with the same escapes.
    let named = named
        .iter()
        .filter_map(|(entry, _)| serde_json::to_string(entry).ok());
    let mut line = format!("rewrites = [{}]", named.collect::<Vec<_>>().join(", "));
    let folders_left = hidden.iter().filter(|(_, folder)| *folder).count();
    let left = [
        (folders_left, "folder"),
        (hidden.len() - folders_left + more, "file"),
    ];
    let left = left.into_iter().filter(|(count, _)| *count > 0);
    let left: Vec<String> = left.map(|(count, what)| counted(count, what)).collect();
    if !left.is_empty() {
        line.push_str(&format!("  # and {}", left.join(" and ")));
    }
    line
}

fn counted(count: usize, what: &str) -> String {
    match count {
        1 => format!("1 more {what}"),
        n => format!("{n} more {what}s"),
    }
}

#[cfg(test)]
mod tests;
