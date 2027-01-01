//! Why Cargo compiled the units of a build again, from what each read this time and the time
//! before.

mod git;

use super::super::Session;
use super::super::discover::FirstParty;
use super::super::locate::Kind;
use super::super::state::{InputRecord, UnitRecord};
use fastgate_base::hash::feed;
use fastgate_base::hex;
use fastgate_base::rebuilt::{Cause, Rebuilt};
use git::GitFiles;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// What the compiled units of a build show of the reason.
#[derive(Default)]
pub(in crate::stale_guard) struct Why {
    units: BTreeSet<PathBuf>,
    packages: BTreeMap<PathBuf, Package>,
    /// Something was compiled for a reason that no file shows.
    unknown: bool,
}

/// What the units of one package read.
#[derive(Default)]
struct Package {
    /// The files that are not as they were, and whether their content changed too.
    moved: BTreeMap<PathBuf, bool>,
    /// What a build script watches though it is not there. Cargo then runs the script every time.
    missing: BTreeSet<PathBuf>,
    /// By each changed unit that other packages use: its files with what they hold.
    shared: Vec<BTreeMap<PathBuf, String>>,
}

impl Why {
    /// Compares what the unit read with its record from the build before.
    pub(super) fn compiled(&mut self, kind: &Kind, prior: Option<&UnitRecord>, now: &UnitRecord) {
        if !self.units.insert(now.unit_key.clone()) {
            return;
        }
        let Some(prior) = prior.filter(|prior| same_tools(prior, now)) else {
            self.unknown = true;
            return;
        };
        let package = self.packages.entry(now.package_root.clone()).or_default();
        let mut edited = false;
        for path in prior.inputs.keys().chain(now.inputs.keys()) {
            let (before, after) = (prior.inputs.get(path), now.inputs.get(path));
            if before != after {
                let content = before.map(content) != after.map(content);
                package.moved.insert(path.clone(), content);
                edited |= content;
            }
            if matches!(after, Some(InputRecord::Absent)) {
                package.missing.insert(path.clone());
            }
        }
        if edited && *kind != Kind::Other {
            let files = now.inputs.iter();
            let files = files.map(|(path, entry)| (path.clone(), content(entry).to_owned()));
            package.shared.push(files.collect());
        }
    }

    /// Cargo's message for a crate from outside the project that it compiled. Cargo writes `fresh`
    /// last.
    pub(in crate::stale_guard) fn outside(&mut self, line: &[u8]) {
        self.unknown |= line.trim_ascii_end().ends_with(br#""fresh":false}"#);
    }
}

fn same_tools(prior: &UnitRecord, now: &UnitRecord) -> bool {
    prior.package_root == now.package_root
        && prior.compiler == now.compiler
        && prior.wrappers == now.wrappers
        && prior.helpers == now.helpers
}

/// What an input holds, whatever its times are.
fn content(entry: &InputRecord) -> &str {
    match entry {
        InputRecord::Absent => "absent",
        InputRecord::Dir => "folder",
        InputRecord::Unreadable => "unreadable",
        InputRecord::Link { target } => target,
        InputRecord::File { sha256, .. } => sha256,
    }
}

impl Package {
    /// Whether a file of the project that it read changed.
    fn edited(&self, git: &GitFiles) -> bool {
        let mut changed = self.moved.iter().filter(|(_, content)| **content);
        changed.any(|(path, _)| git.name(path).is_none())
    }

    /// A hash of the files of the units that other packages use, when an edit changed them.
    fn shared_edit(&self, git: &GitFiles, workspace: &Path) -> Option<String> {
        if self.shared.is_empty() || !self.edited(git) {
            return None;
        }
        let files: BTreeMap<_, _> = self.shared.iter().flatten().collect();
        let mut hash = Sha256::new();
        for (path, content) in files {
            if git.name(path).is_none() {
                let path = path.strip_prefix(workspace).unwrap_or(path);
                feed(&mut hash, path.as_os_str().as_encoded_bytes());
                feed(&mut hash, content.as_bytes());
            }
        }
        Some(hex::encode(&hash.finalize()[..8]))
    }

    /// Git's files that alone made Cargo build the package again. Another file that is missing
    /// does so at every run.
    fn git_watches(&self, git: &GitFiles) -> Option<Vec<String>> {
        let mut names = BTreeSet::new();
        for path in &self.missing {
            names.insert(format!("{} (missing)", git.name(path)?));
        }
        names.extend(self.moved.keys().filter_map(|path| git.name(path)));
        (!names.is_empty()).then(|| names.into_iter().collect())
    }
}

impl Session {
    /// What this build compiled of the workspace, and the one thing that made it. The caller adds
    /// what it cost. `None` when it compiled nothing of it.
    pub(crate) fn rebuilt(&self) -> Option<Rebuilt> {
        let compiled = self
            .all_compiled
            .values()
            .chain(self.call_compiled.values());
        let compiled: BTreeSet<&Path> = compiled.map(|unit| unit.package_root.as_path()).collect();
        let listed = self.first_party.packages.values();
        let names: BTreeMap<&Path, &str> = listed
            .map(|(root, name)| (root.as_path(), name.as_str()))
            .collect();
        let packages = compiled.iter().filter(|root| names.contains_key(*root));
        let packages = u32::try_from(packages.count()).unwrap_or(u32::MAX);
        let build = Compiled {
            packages: &compiled,
            names: &names,
            first_party: &self.first_party,
        };
        let cause = || {
            let git = GitFiles::of(&self.workspace_root);
            self.why.cause(&build, &git, &self.workspace_root)
        };
        (packages > 0).then(|| Rebuilt {
            cause: self.knows_all_it_compiled().then(cause).flatten(),
            packages,
            ..Rebuilt::default()
        })
    }

    fn knows_all_it_compiled(&self) -> bool {
        !self.why.unknown
            && self.peer_compiled.is_empty()
            && self.observed_refusal.is_none()
            && (self.observed.values()).all(|(_, read)| read.refusal.is_none())
    }
}

/// The packages that a build compiled.
struct Compiled<'a> {
    packages: &'a BTreeSet<&'a Path>,
    names: &'a BTreeMap<&'a Path, &'a str>,
    first_party: &'a FirstParty,
}

impl Compiled<'_> {
    /// How many packages use one of `roots`, when nothing else was compiled than these packages
    /// and their users.
    fn users(&self, roots: &[&Path]) -> Option<usize> {
        let users = roots.iter().flat_map(|root| self.first_party.users(root));
        let users: BTreeSet<PathBuf> = users.collect();
        let mut compiled = self.packages.iter();
        let reached = compiled.all(|root| roots.contains(root) || users.contains(*root));
        reached.then_some(users.len())
    }
}

impl Why {
    fn cause(&self, build: &Compiled<'_>, git: &GitFiles, workspace: &Path) -> Option<Cause> {
        if !self.packages.values().any(|package| package.edited(git)) {
            return self.git_moved(build, git);
        }
        // An edit that stays in a package's own tests compiles nothing of another one.
        let mut edits = self
            .packages
            .iter()
            .filter_map(|(root, package)| Some((root, package.shared_edit(git, workspace)?)));
        let (root, content) = edits.next().filter(|_| edits.next().is_none())?;
        Some(Cause::Edit {
            users: u32::try_from(build.users(&[root])?).ok()?,
            package: (*build.names.get(root.as_path())?).to_owned(),
            content,
        })
    }

    fn git_moved(&self, build: &Compiled<'_>, git: &GitFiles) -> Option<Cause> {
        let mut roots = Vec::new();
        let mut watches = BTreeMap::new();
        for (root, package) in &self.packages {
            if let Some(files) = package.git_watches(git) {
                roots.push(root.as_path());
                watches.insert((*build.names.get(root.as_path())?).to_owned(), files);
            }
        }
        build.users(&roots)?;
        (!watches.is_empty()).then_some(Cause::Git { watches })
    }
}

#[cfg(test)]
mod tests;
