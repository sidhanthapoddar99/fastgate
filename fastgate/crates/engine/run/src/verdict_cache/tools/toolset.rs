//! What `mise` answered, kept for the looks that follow while no command ran.
//!
//! `mise which <name>` names the first folder of `mise bin-paths` that holds `<name>` as a program,
//! so one question settles all of them. While mise itself is the same program and lists the same
//! folders in the same order, and neither a folder nor the file it holds under that name changed,
//! mise names the same program.
//! Every look asks mise for the folders itself, so this never guesses which config files, variables
//! or installs mise reads: a change of any of them that matters changes the list. The states are
//! read before mise is asked for the program, so a tool that changes meanwhile is asked for again.
//!
//! An answer is kept only when it agrees with the folders, so a program that only bears the name of
//! mise, or a release that finds programs in another way, is asked every time.

use super::NO_ANSWER;
use super::shared::is_manager_which;
use crate::language::ToolQuery;
use fastgate_base::fs::inspect::Identity;
use fastgate_base::path::resolve_guarded;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io::ErrorKind;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// The state of mise itself, then of each folder and of the file it holds under one name, `None`
/// for what is not there.
type States = Vec<Option<Identity>>;

/// What mise answered in one folder and environment.
#[derive(Serialize, Deserialize)]
struct Toolset {
    /// The keyed digest of the question for the folders, its place and its environment.
    key: String,
    folders: String,
    answers: BTreeMap<String, (States, Result<String, String>)>,
}

#[derive(Default, Serialize, Deserialize)]
struct Known(Vec<Toolset>);

static KNOWN: Mutex<Known> = Mutex::new(Known(Vec::new()));

fn kept() -> MutexGuard<'static, Known> {
    KNOWN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What this process knows of mise's answers, for the worker it starts.
pub fn answers() -> Vec<u8> {
    let known = kept();
    if known.0.is_empty() {
        return Vec::new();
    }
    serde_json::to_vec(&*known).unwrap_or_default()
}

/// Takes over what [`answers`] gave in the process that started this one.
pub fn receive(bytes: &[u8]) {
    if let Ok(handed) = serde_json::from_slice(bytes) {
        *kept() = handed;
    }
}

/// Drops every answer, because a process ran that may have changed a tool or its settings.
pub fn forget() {
    kept().0.clear();
}

impl Known {
    fn answer(&self, asked: &Question) -> Option<Result<String, String>> {
        let toolset = self.0.iter().find(|toolset| toolset.key == asked.key)?;
        let (states, answer) = toolset.answers.get(&asked.name)?;
        (toolset.folders == asked.folders && *states == asked.states).then(|| answer.clone())
    }

    fn keep(&mut self, asked: Question, answer: Result<String, String>) {
        let place = |toolset: &Toolset| toolset.key == asked.key;
        (self.0).retain(|toolset| !place(toolset) || toolset.folders == asked.folders);
        let at = self.0.iter().position(place).unwrap_or_else(|| {
            self.0.push(Toolset {
                key: asked.key.clone(),
                folders: asked.folders.clone(),
                answers: BTreeMap::new(),
            });
            self.0.len() - 1
        });
        let answers = &mut self.0[at].answers;
        answers.insert(asked.name, (asked.states, answer));
    }
}

/// The question whose answer settles `query`, when `query` asks mise for a program. Never on
/// Windows, where a program's file has one of many endings, so its name does not say which file to
/// watch.
pub(super) fn folders_of(query: &ToolQuery) -> Option<ToolQuery> {
    let stem = Path::new(&query.program)
        .file_stem()
        .and_then(OsStr::to_str)?;
    (!cfg!(windows) && is_manager_which(query) && stem.eq_ignore_ascii_case("mise"))
        .then(|| ToolQuery::new(&query.program, ["bin-paths"], &query.cwd))
}

/// A question for one program, with the folders mise lists now and their states.
pub(super) struct Question {
    key: String,
    folders: String,
    name: String,
    states: States,
}

impl Question {
    /// The question for the program `name` to the `mise` that listed `folders`. `None` when a
    /// folder is not absolute or a state cannot be read, so mise is asked.
    pub(super) fn new(key: String, folders: String, mise: &Path, name: &str) -> Option<Self> {
        let mut states = vec![Some(state(mise)??)];
        for folder in folders.lines().map(Path::new) {
            if !folder.is_absolute() {
                return None;
            }
            states.push(state(folder)?);
            states.push(state(&folder.join(name))?);
        }
        let name = name.to_owned();
        Some(Self {
            key,
            folders,
            name,
            states,
        })
    }

    /// The answer an earlier look got, when everything it rests on is as it was.
    pub(super) fn known(&self) -> Option<Result<String, String>> {
        kept().answer(self)
    }

    /// Keeps `answer`, which mise gave after this question read the states.
    pub(super) fn keep(self, answer: &Result<String, String>) {
        if self.agrees(answer) {
            kept().keep(self, answer.clone());
        }
    }

    /// Whether `answer` is what the folders say: the file of that name in the first of them that
    /// holds one, or no answer when none does.
    fn agrees(&self, answer: &Result<String, String>) -> bool {
        let mut folders = self.folders.lines().zip(self.states[1..].chunks(2));
        let holds = folders.find(|(_, states)| states[1].is_some());
        match (answer, holds) {
            (Ok(path), Some((folder, _))) => {
                Path::new(path.trim_end()) == Path::new(folder).join(&self.name)
            }
            (Err(why), None) => !self.folders.is_empty() && why.ends_with(NO_ANSWER),
            _ => false,
        }
    }
}

/// What is at `path`, through its links. `None` when that cannot be told.
fn state(path: &Path) -> Option<Option<Identity>> {
    let resolved = resolve_guarded(path)?;
    match std::fs::metadata(&resolved) {
        Ok(meta) => Identity::from_path(&resolved, &meta).ok().map(Some),
        Err(why) if why.kind() == ErrorKind::NotFound => Some(None),
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests;
