//! Checks a project: finds its lockfiles and CI files, matches every version against the lists, and
//! keeps what it found by the file's content.

use crate::language::Language;
use crate::list::{Detail, Kind, ListState, Table, Versions};
use crate::lockfile::{self, Found, Lock, Package, Summary};
use crate::severity::Severity;
use crate::unread::Forms;
use crate::version::{Version, Within, can_be, later, same, within};
use fastgate_base::fs::regular::{self, Refused};
use fastgate_base::time::now_ms;
use fastgate_store::Home;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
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
    /// False when nobody knows whether it is affected: the version cannot be compared, or it is a
    /// loose one that stands for many and only some of those are.
    pub certain: bool,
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
    /// Each form that no list is held against, with how many there are: `11 images`.
    pub unread: Vec<String>,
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
    let mut forms = Forms::of(root, files, &excluded);
    let mut left_out = Vec::new();
    let mut keep = |path: &String| {
        let excluded = excluded(path);
        if excluded {
            left_out.push(path.clone());
        }
        !excluded
    };
    // A lockfile that is left out still says where its manifest's packages are.
    let (left, found): (Vec<_>, Vec<_>) = found.into_iter().partition(|found| !keep(&found.path));
    manifests.retain(|manifest| keep(&manifest.path));
    if found.is_empty() && manifests.is_empty() {
        return Ok(Checked {
            excluded: left_out,
            of_others,
            unread: forms.named(),
            ..Checked::default()
        });
    }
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
    for found in &found {
        let state = checked
            .lists
            .iter()
            .find(|(language, _)| *language == found.language);
        let generation = state.map_or(0, |(_, state)| state.generation);
        let read = match read_one(&table, root, found, generation, &mut forms) {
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
    checked.unread = forms.named();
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

/// `None` when the file is gone from the disk.
fn read_one(
    table: &Table,
    root: &Path,
    found: &Found,
    generation: u64,
    forms: &mut Forms,
) -> Result<Option<Read>, String> {
    let bytes = match regular::read(&root.join(&found.path), LONGEST) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return Ok(None),
        Err(Refused::NotRegular(_)) => return Err("it is not a regular file".to_owned()),
        Err(Refused::TooLong) => return Err("it is too long".to_owned()),
        Err(Refused::Failed(e)) => return Err(format!("it could not be read: {e}")),
    };
    if found.language.is_ci() {
        forms.images_of(&String::from_utf8_lossy(&bytes));
    }
    let content = fastgate_base::hex::encode(Sha256::digest(&bytes));
    let key = format!("{}-{}-{content}", found.format.id(), lockfile::READERS);
    let lock = match table.kept(&key, generation)? {
        Some(kept) if kept.matches.is_some() => {
            return Ok(Some(Read {
                key,
                summary: kept.summary,
                lock: None,
                matches: kept.matches,
                used_ms: Some(kept.used_ms),
            }));
        }
        Some(_) => table.packages(&key)?,
        // It may not be text at all.
        None if found.format == lockfile::Format::Unread => found.format.read("")?,
        None => {
            let text = std::str::from_utf8(&bytes).map_err(|_| "it is not UTF-8")?;
            let lock = found.format.read(text)?;
            lock.once(|name| found.language.name(name))
        }
    };
    let matches = match generation {
        0 => None,
        _ => Some(self::matches(table, found.language, &lock)?),
    };
    Ok(Some(Read {
        key,
        summary: lock.summary(),
        lock: Some(lock),
        matches,
        used_ms: None,
    }))
}

/// Every finding about the packages of one lockfile.
pub(crate) fn matches(
    table: &Table,
    language: Language,
    lock: &Lock,
) -> Result<Vec<Match>, String> {
    let mut all = Vec::new();
    for package in &lock.packages {
        let mut hits = Vec::new();
        for name in language.names(&package.name) {
            let about = table.about(language, &name)?.into_iter();
            hits.extend(
                about.filter_map(|(detail, versions)| hit(language, package, detail, &versions)),
            );
        }
        for group in grouped(hits) {
            all.push(one_finding(table, language, package, group)?);
        }
    }
    Ok(all)
}

/// One advisory that is about a package's version, or may be.
struct Hit {
    detail: Detail,
    fixed: Option<String>,
    certain: bool,
}

fn hit(language: Language, package: &Package, detail: Detail, versions: &Versions) -> Option<Hit> {
    let version = Version::meant(language, &package.version);
    let is = |text: &String| match &version {
        Some(version) => same(language, version, text),
        None => text == &package.version,
    };
    let may_be = |text: &String| (version.as_ref()).is_some_and(|version| can_be(version, text));
    let mut affected = versions.single.iter().any(is);
    let mut certain = affected || !versions.single.iter().any(may_be);
    let mut fixes = Vec::new();
    for range in &versions.ranges {
        let within = match &version {
            Some(version) => within(language, version, range),
            None => Within::Unknown,
        };
        match within {
            Within::Yes(fixed) => {
                affected = true;
                fixes.extend(fixed);
            }
            Within::Unknown => certain = false,
            Within::No => {}
        }
    }
    if !affected && certain {
        return None;
    }
    // A version that ends one range may still be in another.
    let still = |fix: &String| {
        let fix = Version::read(language, fix);
        fix.is_none_or(|fix| {
            let mut each = versions.ranges.iter().map(|r| within(language, &fix, r));
            each.any(|within| within != Within::No)
        })
    };
    let fixed = (fixes.into_iter())
        .reduce(|a, b| later(language, a, b))
        .filter(|fix| affected && !still(fix));
    Some(Hit {
        detail,
        fixed,
        certain: affected,
    })
}

/// Puts the records that share an ID or another name together.
fn grouped(hits: Vec<Hit>) -> Vec<Vec<Hit>> {
    let mut groups: Vec<Vec<Hit>> = Vec::new();
    for hit in hits {
        let names = |detail: &Detail| -> Vec<String> {
            let aliases = detail.aliases.iter().cloned();
            std::iter::once(detail.id.clone()).chain(aliases).collect()
        };
        let own = names(&hit.detail);
        let shares = |group: &Vec<Hit>| {
            group
                .iter()
                .any(|other| names(&other.detail).iter().any(|name| own.contains(name)))
        };
        let (same, others): (Vec<_>, Vec<_>) = groups.into_iter().partition(shares);
        groups = others;
        groups.push(same.into_iter().flatten().chain([hit]).collect());
    }
    groups
}

fn one_finding(
    table: &Table,
    language: Language,
    package: &Package,
    group: Vec<Hit>,
) -> Result<Match, String> {
    let mut ids: Vec<String> = group.iter().map(|hit| hit.detail.id.clone()).collect();
    ids.sort();
    // A step in a folder and its repository can have one record.
    ids.dedup();
    let mut aliases: Vec<String> = (group.iter())
        .flat_map(|hit| hit.detail.aliases.iter().cloned())
        .filter(|alias| !ids.contains(alias))
        .collect();
    aliases.sort();
    aliases.dedup();
    let mut severity = group.iter().filter_map(|hit| hit.detail.severity).max();
    if severity.is_none() {
        for alias in &aliases {
            severity = severity.max(table.severity(language, alias)?);
        }
    }
    let kind = group.iter().map(|hit| hit.detail.kind).max();
    let title = group
        .iter()
        .map(|hit| &hit.detail.title)
        .find(|title| !title.is_empty());
    Ok(Match {
        package: package.name.clone(),
        version: package.version.clone(),
        kind: kind.unwrap_or(Kind::Vulnerability),
        severity,
        title: title.cloned().unwrap_or_default(),
        certain: group.iter().any(|hit| hit.certain),
        development: package.development,
        by: package.by.clone(),
        fixed: (group.into_iter().filter_map(|hit| hit.fixed)).reduce(|a, b| later(language, a, b)),
        ids: ids.into_iter().chain(aliases).collect(),
    })
}

#[cfg(test)]
mod tests;
