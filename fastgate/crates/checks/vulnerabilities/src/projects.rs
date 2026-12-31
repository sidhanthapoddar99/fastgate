//! The last check of each project on this machine. It is kept without its answer, so a view can
//! give the answer again with the lists as they are now, and never reads a project's folder.

use crate::check::{self, Checked, Lockfile, Outcome};
use crate::language::Language;
use crate::list::{Every, ListState, Table};
use crate::report::{List, Policy, Report};
use crate::unread::Unread;
use fastgate_store::Home;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// An unchanged project is noted again after this long, so its last check stays about right.
const AGAIN_MS: u64 = 60 * 60 * 1000;

/// One project as its last check left it.
#[derive(Debug, Clone, PartialEq)]
pub struct Seen {
    pub project: String,
    /// The checkout that was checked last. A project can have several.
    pub root: PathBuf,
    pub checked_ms: u64,
    pub report: Report,
}

/// Every project, and the lists they share.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Machine {
    pub projects: Vec<Seen>,
    pub lists: Vec<List>,
}

/// What a check looked at, with the rules it judged by.
#[derive(Serialize, Deserialize)]
struct Noted {
    lockfiles: Vec<File>,
    without_lockfile: Vec<(String, Language)>,
    of_others: usize,
    excluded: Vec<String>,
    #[serde(default)]
    unread: Unread,
    policy: Policy,
}

#[derive(Serialize, Deserialize)]
struct File {
    path: String,
    language: Language,
    /// The key of what was read from it, or why nothing was.
    read: Result<String, String>,
}

/// Notes the check of the checkout at `root`. `project` names it, and is asked only when there is
/// something to write. It never waits for another writer, because the next check notes the same.
pub fn note(
    home: &Home,
    root: &Path,
    project: impl FnOnce() -> Option<String>,
    checked: &Checked,
    policy: &Policy,
    now: u64,
) {
    let nothing = checked.lockfiles.is_empty()
        && checked.without_lockfile.is_empty()
        && checked.excluded.is_empty();
    // A project without packages makes no table, and leaves one that is there.
    if nothing && Table::size(home) == 0 {
        return;
    }
    let (Ok(mut table), Some(root)) = (Table::open(home), root.to_str()) else {
        return;
    };
    let before = table.noted(root).ok().flatten();
    if nothing {
        if before.is_some() {
            table.forget(root);
        }
        return;
    }
    let Ok(text) = serde_json::to_string(&Noted::of(checked, policy)) else {
        return;
    };
    let same = before.is_some_and(|(at, was)| was == text && now.saturating_sub(at) < AGAIN_MS);
    if let Some(project) = (!same).then(project).flatten() {
        table.note(root, &project, now, &text);
    }
}

/// The checkouts that were checked here: each one's project, its folder and when.
pub fn checkouts(home: &Home) -> Result<Vec<(String, String, u64)>, String> {
    match Table::size(home) {
        0 => Ok(Vec::new()),
        _ => Table::open(home)?.checkouts(),
    }
}

/// Drops the last check of every checkout of `project` that was made up to `until_ms`. What was read from a lockfile stays, by the
/// key of its content, because another project can have the same one.
pub fn forget(home: &Home, project: &str, until_ms: i64) -> Result<(), String> {
    match Table::size(home) {
        0 => Ok(()),
        _ => Table::open(home)?.forget_project(project, until_ms),
    }
}

/// Every project that was checked here, with the answer the lists give now, on the day `today`.
/// Of several checkouts of a project the one checked last counts, and one that is gone does not.
pub fn projects(home: &Home, every: Every, now: u64, today: &str) -> Result<Machine, String> {
    if Table::size(home) == 0 {
        return Ok(Machine::default());
    }
    let table = Table::open(home)?;
    table.hold()?;
    let mut lists = Vec::new();
    for language in table.languages()? {
        lists.push((language, table.state(language)?.unwrap_or_default()));
    }
    let mut named = BTreeSet::new();
    let mut projects = Vec::new();
    for (root, project, checked_ms, text) in table.every_noted()? {
        let root = PathBuf::from(root);
        // Written by another version, it is written again by the next check.
        let Ok(mut noted) = serde_json::from_str::<Noted>(&text) else {
            continue;
        };
        if named.contains(&project) || !root.is_dir() {
            continue;
        }
        named.insert(project.clone());
        noted.policy.every = every;
        for accept in &mut noted.policy.accept {
            accept.over = accept.until.as_str() <= today;
        }
        let checked = noted.lockfiles.into_iter();
        let mut lockfiles = Vec::new();
        for file in checked {
            lockfiles.push(again(&table, &lists, file)?);
        }
        let used =
            |language: &Language| lockfiles.iter().any(|l: &Lockfile| l.language == *language);
        let checked = Checked {
            lists: (lists.iter().filter(|(language, _)| used(language)).cloned()).collect(),
            without_lockfile: noted.without_lockfile,
            of_others: noted.of_others,
            excluded: noted.excluded,
            unread: noted.unread,
            lockfiles,
        };
        projects.push(Seen {
            report: Report::new(checked, &noted.policy, now),
            project,
            root,
            checked_ms,
        });
    }
    table.release()?;
    let lists = lists.into_iter().map(List::from).collect();
    Ok(Machine { projects, lists })
}

/// What the lists say now of a lockfile that was read before.
fn again(table: &Table, lists: &[(Language, ListState)], file: File) -> Result<Lockfile, String> {
    let File {
        path,
        language,
        read,
    } = file;
    let state = lists.iter().find(|(of, _)| *of == language);
    let generation = state.map_or(0, |(_, state)| state.generation);
    let (key, outcome) = match read {
        Err(why) => (None, Outcome::Unknown(why)),
        Ok(key) if generation == 0 => (Some(key), Outcome::NoList),
        Ok(key) => match table.kept(&key, generation)? {
            None => {
                let why = "what was read from it is no longer kept, and the next check reads it";
                (Some(key), Outcome::Unknown(why.to_owned()))
            }
            Some(kept) => {
                let matches = match kept.matches {
                    Some(matches) => matches,
                    None => check::matches(table, language, &table.packages(&key)?)?,
                };
                (Some(key), Outcome::of(&kept.summary, matches))
            }
        },
    };
    Ok(Lockfile {
        path,
        language,
        key,
        outcome,
    })
}

impl Noted {
    fn of(checked: &Checked, policy: &Policy) -> Self {
        let file = |lockfile: &Lockfile| File {
            path: lockfile.path.clone(),
            language: lockfile.language,
            read: match (&lockfile.key, &lockfile.outcome) {
                (_, Outcome::Unknown(why)) => Err(why.clone()),
                (Some(key), _) => Ok(key.clone()),
                (None, _) => Err("it was not read".to_owned()),
            },
        };
        Self {
            lockfiles: checked.lockfiles.iter().map(file).collect(),
            without_lockfile: checked.without_lockfile.clone(),
            of_others: checked.of_others,
            excluded: checked.excluded.clone(),
            unread: checked.unread.clone(),
            policy: policy.clone(),
        }
    }
}

#[cfg(test)]
mod tests;
