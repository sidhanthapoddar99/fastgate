//! Checks a project: finds its lockfiles and CI files, matches every version in them against the
//! lists, and keeps what it found by the file's content.

mod matching;

pub(crate) use matching::matches;

use crate::language::Language;
use crate::list::{Kind, ListState, Table};
use crate::lockfile::{self, Format, Found, Lock, Summary};
use crate::named::Named;
use crate::severity::Severity;
use crate::unread::{self, Unread};
use fastgate_base::fs::regular::{self, Refused};
use fastgate_base::time::now_ms;
use fastgate_store::Home;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::Path;

/// The longest lockfile read.
pub(crate) const LONGEST: usize = 256 << 20;

const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// One package of a lockfile that an advisory names, with every record that says the same.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Match {
    pub package: String,
    pub version: String,
    pub kind: Kind,
    /// `None` when no source gives one.
    pub severity: Option<Severity>,
    /// The records' own IDs, then their other names, such as a CVE number.
    pub ids: Vec<String>,
    pub title: String,
    /// The first version without the finding, when one is known.
    pub fixed: Option<String>,
    /// Only development needs the package, as far as the lockfile says.
    pub development: bool,
    /// The package the project names itself that brings this one in.
    pub by: Option<String>,
    /// False when the version could not be compared, or can mean several of which only some are
    /// affected, so nobody knows whether it is.
    pub certain: bool,
    #[serde(flatten)]
    pub named: Named,
}

impl Match {
    /// Whether nobody knows only because the file names no whole version.
    pub fn is_loose(&self) -> bool {
        !self.certain && !self.named.given.is_whole()
    }
}

/// What one lockfile showed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lockfile {
    /// From the project's folder.
    pub path: String,
    pub language: Language,
    /// The name of what is kept of it. `None` when it could not be read.
    pub(crate) key: Option<String>,
    pub outcome: Outcome,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Every package was looked up.
    Read {
        packages: usize,
        /// Packages from Git, a folder or a registry of the project's own, which no list knows.
        elsewhere: usize,
        matches: Vec<Match>,
    },
    /// The list of its language was never read.
    NoList,
    /// Nothing is known about it, for this reason.
    Unknown(String),
}

impl Outcome {
    pub(crate) fn of(lock: &Summary, matches: Vec<Match>) -> Self {
        Self::Read {
            packages: lock.packages,
            elsewhere: lock.elsewhere,
            matches,
        }
    }
}

/// What a check of a project showed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Checked {
    pub lockfiles: Vec<Lockfile>,
    /// Manifests that name packages, with no lockfile that says which versions are installed.
    pub without_lockfile: Vec<(String, Language)>,
    /// Where the list of each language the project uses stands.
    pub lists: Vec<(Language, ListState)>,
    /// How many lockfiles are in folders of other people's code.
    pub of_others: usize,
    /// Lockfiles and manifests the project leaves out.
    pub excluded: Vec<String>,
    /// What comes from outside in a form that nothing here reads.
    pub unread: Unread,
}

/// Checks the project at `root`, whose files are `files`, by their paths from it. A lockfile or a
/// manifest that `excluded` names is only listed.
pub fn check(
    home: &Home,
    root: &Path,
    files: &[String],
    excluded: impl Fn(&str) -> bool,
) -> Result<Checked, String> {
    let lockfile::Files {
        lockfiles: found,
        mut manifests,
        of_others,
    } = lockfile::find(files);
    let mut left_out = Vec::new();
    let mut keep = |path: &String| {
        let excluded = excluded(path);
        if excluded {
            left_out.push(path.clone());
        }
        !excluded
    };
    // A lockfile that is left out still says where its manifest's packages are.
    let (left, mut found): (Vec<_>, Vec<_>) =
        found.into_iter().partition(|found| !keep(&found.path));
    manifests.retain(|manifest| keep(&manifest.path));
    if found.is_empty() && manifests.is_empty() {
        return Ok(Checked {
            excluded: left_out,
            of_others,
            unread: Texts::default().unread(root, files, &excluded),
            ..Checked::default()
        });
    }
    // One that answers for others comes before them.
    found.sort_by_key(|found| found.format.answered_by().is_some());
    let mut table = Table::open(home)?;
    // One state of the lists for the whole answer, also while a refresh changes them.
    table.hold()?;
    let mut checked = Checked {
        excluded: left_out,
        of_others,
        ..Checked::default()
    };
    let mut new = Vec::new();
    for language in crate::used(&found) {
        let state = table.state(language)?;
        if state.is_none() {
            new.push(language);
        }
        checked.lists.push((language, state.unwrap_or_default()));
    }
    // Nobody knows which folders one that is left out covers beside its own.
    let mut covers: Vec<_> = (left.iter())
        .map(|found| (found, Some(Vec::new())))
        .collect();
    let (mut fresh, mut used, now) = (Vec::new(), Vec::new(), now_ms());
    let mut texts = Texts::default();
    for found in &found {
        let state = checked
            .lists
            .iter()
            .find(|(language, _)| *language == found.language);
        let generation = state.map_or(0, |(_, state)| state.generation);
        let read = match texts.read(&table, root, found, generation) {
            // It is gone from the disk.
            Ok(None) => continue,
            Ok(Some(read)) => read,
            Err(why) => {
                covers.push((found, None));
                checked.lockfiles.push(Lockfile {
                    path: found.path.clone(),
                    language: found.language,
                    key: None,
                    outcome: Outcome::Unknown(why),
                });
                continue;
            }
        };
        covers.push((found, read.summary.members.clone()));
        checked.lockfiles.push(Lockfile {
            path: found.path.clone(),
            language: found.language,
            key: Some(read.key.clone()),
            outcome: match read.matches.as_ref().filter(|_| generation > 0) {
                None => Outcome::NoList,
                Some(matches) => Outcome::of(&read.summary, matches.clone()),
            },
        });
        match read.used_ms {
            Some(at) if now.saturating_sub(at) > DAY_MS => used.push(read.key),
            Some(_) => {}
            None => fresh.push((read, found.language, generation)),
        }
    }
    table.release()?;
    if !new.is_empty() {
        table.meets(&new);
    }
    let used: Vec<&str> = used.iter().map(String::as_str).collect();
    table.used(&used, now);
    // Before a list was ever read there is nothing to match, and the refresh that brings it
    // matches what is kept here.
    let keep: Vec<_> = (fresh.iter())
        .filter_map(|(read, language, generation)| {
            Some(crate::list::Keep {
                key: &read.key,
                language: *language,
                lock: read.lock.as_ref()?,
                generation: *generation,
                matches: read.matches.as_deref().unwrap_or_default(),
            })
        })
        .collect();
    table.keep(&keep, now);
    checked.unread = texts.unread(root, files, &excluded);
    for manifest in manifests {
        let covered =
            (covers.iter()).any(|(found, members)| manifest.covered_by(found, members.as_deref()));
        if !covered && manifest.needs_packages(root) {
            checked
                .without_lockfile
                .push((manifest.path, manifest.language));
        }
    }
    Ok(checked)
}

/// One lockfile with its matches.
struct Read {
    key: String,
    summary: Summary,
    /// `None` when all that is asked of it is kept.
    lock: Option<Lock>,
    matches: Option<Vec<Match>>,
    /// When a check last used what is kept. `None`: it is not kept yet in this form.
    used_ms: Option<u64>,
}

/// The CI files read so far. One can answer for another, and each names more than its steps.
#[derive(Default)]
struct Texts(HashMap<String, (Format, Content)>);

impl Texts {
    /// `None` when the file is gone from the disk.
    fn read(
        &mut self,
        table: &Table,
        root: &Path,
        found: &Found,
        generation: u64,
    ) -> Result<Option<Read>, String> {
        let Some(content) = Content::of(root, &found.path)? else {
            return Ok(None);
        };
        let wanted = found.format.answered_by();
        let answer = (self.0.values()).find(|(format, _)| wanted == Some(*format));
        let answer = answer.map(|(_, content)| content);
        let read = read_one(table, found, generation, &content, answer);
        if found.language.is_ci() {
            self.0.insert(found.path.clone(), (found.format, content));
        }
        read.map(Some)
    }

    fn unread(&self, root: &Path, files: &[String], excluded: &dyn Fn(&str) -> bool) -> Unread {
        let read = |path: &str| self.0.get(path).map(|(_, content)| content.bytes.as_slice());
        unread::count(root, files, excluded, &read)
    }
}

/// The bytes of a file and the name of its content.
struct Content {
    bytes: Vec<u8>,
    name: String,
}

impl Content {
    /// `None` when the file is gone from the disk.
    fn of(root: &Path, path: &str) -> Result<Option<Self>, String> {
        let bytes = match regular::read(&root.join(path), LONGEST) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => return Ok(None),
            Err(Refused::NotRegular(_)) => return Err("it is not a regular file".to_owned()),
            Err(Refused::TooLong) => return Err("it is too long".to_owned()),
            Err(Refused::Failed(e)) => return Err(format!("it could not be read: {e}")),
        };
        let name = fastgate_base::hex::encode(Sha256::digest(&bytes));
        Ok(Some(Self { bytes, name }))
    }

    fn text(&self) -> Result<&str, String> {
        std::str::from_utf8(&self.bytes).map_err(|_| "it is not UTF-8".to_owned())
    }
}

/// Reads one file. `answer` is the file that answers for some of what this one names.
fn read_one(
    table: &Table,
    found: &Found,
    generation: u64,
    content: &Content,
    answer: Option<&Content>,
) -> Result<Read, String> {
    let mut key = format!("{}-{}-{}", found.format.id(), lockfile::READERS, content.name);
    if let Some(answer) = answer {
        key = format!("{key}-{}", answer.name);
    }
    let lock = match table.kept(&key, generation)? {
        Some(kept) if kept.matches.is_some() => {
            return Ok(Read {
                key,
                summary: kept.summary,
                lock: None,
                matches: kept.matches,
                used_ms: Some(kept.used_ms),
            });
        }
        Some(_) => table.packages(&key)?,
        // It may not be text at all.
        None if found.format == Format::Unread => found.format.read("", None)?,
        None => {
            let answer = answer.and_then(|answer| answer.text().ok());
            let lock = found.format.read(content.text()?, answer)?;
            lock.once(|name| found.language.name(name))
        }
    };
    let matches = match generation {
        0 => None,
        _ => Some(self::matches(table, found.language, &lock)?),
    };
    Ok(Read {
        key,
        summary: lock.summary(),
        lock: Some(lock),
        matches,
        used_ms: None,
    })
}

#[cfg(test)]
mod tests;
