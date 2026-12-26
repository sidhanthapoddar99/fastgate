//! The one answer to whether a path is an output of a target, and by which proof. An output is
//! what a run may write: it counts for nothing, so it is not in the key, not compared, never listed
//! as appeared or omitted and never watched.
//!
//! The proofs, each known before the first build:
//! - a root that the target's own tool names, such as Cargo's target folder or `GOCACHE`, whether
//!   it exists yet or not;
//! - a folder that holds a `CACHEDIR.TAG` with the signature that the tag's own definition gives;
//! - a name that the project's committed `.fastignore` takes out;
//! - a name of the one list of caches, [`fastgate_base::ignored::CACHES`], in a path Git ignores;
//! - a glob of what the target's build writes, in a path Git ignores;
//! - a name that CTest gives to its own notes, in the folder whose tests it runs.
//!
//! What Git tracks, or the config names as a read, is an input wherever it lies, so nobody asks
//! about it. A file that Git would add is asked with [`Outputs::untracked`], where only a tool's
//! root, a tag, `.fastignore` and CTest's own file beside its notes prove anything: a name such as
//! `coverage` is also a source folder, and only Git's ignore is the project's word that a folder so
//! named is not source. A path that Git ignores is asked with [`Outputs::ignored`], where every
//! proof counts. An empty folder, which Git can neither track, ignore nor list, holds no source, so
//! it is asked as a path that Git ignores: a cache name takes it out, as it does an ignored folder.

use crate::Unkeyable;
use crate::globs::GlobScope;
use fastgate_base::ignored::{CACHES, cache_tag, ctest_note};
use fastgate_workspace::config::IgnoreDecision;
use fastgate_workspace::select::Pattern;
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, PoisonError};

/// A name that stands for any file of a folder: a glob that matches it there names all of them.
pub const ANY: &str = "\u{1}";

/// Why a path is an output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Proof {
    /// A root that the target's tool names.
    Tool,
    /// A folder at or above it holds a cache tag.
    Tagged,
    /// A name of the shared list of caches.
    Cache,
    /// A name that `.fastignore` takes out.
    Excluded,
    /// The target's build writes it.
    Made,
    /// CTest wrote it for itself.
    Note,
}

/// The outputs of one target in one checkout.
pub struct Outputs {
    /// The checkout's top, resolved.
    top: PathBuf,
    /// The project's folder, relative to the top, where the globs of `made` begin.
    project: PathBuf,
    /// The tool's roots inside the checkout, relative to its top.
    roots: Vec<PathBuf>,
    /// The tool's roots elsewhere, resolved, such as a folder in fastgate's home.
    elsewhere: Vec<PathBuf>,
    exclude: fastgate_workspace::config::FastIgnore,
    made: Option<GlobScope>,
    made_globs: Vec<String>,
    /// Whether each folder looked at holds a tag, so a folder is read once.
    tags: Mutex<BTreeMap<PathBuf, bool>>,
}

/// Serializable outputs configuration for coordinator-to-worker handoff inside one run.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputsHandoff {
    roots: Vec<PathBuf>,
    elsewhere: Vec<PathBuf>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    made_globs: Vec<String>,
}

impl Outputs {
    /// The outputs in the checkout whose resolved top is `top`, of a project in its folder
    /// `project`, relative to the top. `roots` are absolute folders that the target's tools named;
    /// one may not exist yet. A root that is the checkout or holds the project's folder is no
    /// output, because it would take the project's own files out.
    pub fn new(
        top: &Path,
        project: &Path,
        roots: &[PathBuf],
        exclude: &fastgate_workspace::config::FastIgnore,
        made: &[Pattern],
    ) -> Result<Self, Unkeyable> {
        let mut inside = Vec::new();
        let mut elsewhere = Vec::new();
        for root in roots.iter().filter_map(|root| resolved(root)) {
            match root.strip_prefix(top) {
                Ok(own) if !project.starts_with(own) => inside.push(own.to_owned()),
                Ok(_) => {}
                Err(_) => elsewhere.push(root),
            }
        }
        Ok(Self {
            top: top.to_owned(),
            project: project.to_owned(),
            roots: inside,
            elsewhere,
            exclude: exclude.clone(),
            made: (!made.is_empty())
                .then(|| GlobScope::new(made))
                .transpose()?,
            made_globs: made.iter().map(|p| p.glob.clone()).collect(),
            tags: Mutex::default(),
        })
    }

    /// The tool's roots inside the checkout, relative to its top.
    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    pub fn to_handoff(&self) -> OutputsHandoff {
        OutputsHandoff {
            roots: self.roots.clone(),
            elsewhere: self.elsewhere.clone(),
            made_globs: self.made_globs.clone(),
        }
    }

    pub fn from_handoff(
        handoff: OutputsHandoff,
        top: &Path,
        project: &Path,
        exclude: &fastgate_workspace::config::FastIgnore,
        root: &Path,
    ) -> Option<Self> {
        let made = if handoff.made_globs.is_empty() {
            None
        } else {
            let patterns: Vec<Pattern> = handoff
                .made_globs
                .iter()
                .map(|glob| Pattern::in_file(glob.clone(), root))
                .collect();
            Some(GlobScope::new(&patterns).ok()?)
        };
        Some(Self {
            top: top.to_owned(),
            project: project.to_owned(),
            roots: handoff.roots,
            elsewhere: handoff.elsewhere,
            exclude: exclude.clone(),
            made,
            made_globs: handoff.made_globs,
            tags: Mutex::default(),
        })
    }

    /// The proof that `path`, relative to the checkout's top and ignored by Git, is an output,
    /// found from its names alone. It reads nothing, so a walk asks it before it opens a folder.
    /// Only a path with the names of CTest's notes costs a look, whether CTest runs tests there.
    pub fn ignored(&self, path: &Path) -> Option<Proof> {
        if self.exclude.keeps(path, false) {
            return None;
        }
        self.ignored_by((path, false), path)
    }

    /// [`Outputs::ignored`] for a walk that entered every folder above `path`: only its own name
    /// can make it a cache, because a folder above it that was a cache was never entered. The walk
    /// knows whether it is a folder, so a line for folders alone, such as `!/vendor/kept/`, holds.
    pub fn ignored_last(&self, path: &Path, dir: bool) -> Option<Proof> {
        let name = Path::new(path.file_name().unwrap_or_default());
        self.ignored_by((path, dir), name)
    }

    /// The proof that the file `path`, relative to the checkout's top, which Git would add, is an
    /// output: a tool's root, `.fastignore`, a tag in a folder above it, read once each, or one of
    /// CTest's notes.
    pub fn untracked(&self, path: &Path) -> Option<Proof> {
        let tagged = || {
            let above = path.ancestors().skip(1);
            let mut folders: Vec<_> = above.filter(|at| !at.as_os_str().is_empty()).collect();
            // The folder nearest the top first, as a walk meets them.
            folders.reverse();
            folders
                .into_iter()
                .any(|folder| self.tagged(&self.top.join(folder)))
        };
        if self.exclude.keeps(path, false) {
            return None;
        }
        self.named(path, false)
            .or_else(|| tagged().then_some(Proof::Tagged))
            .or_else(|| self.note(path))
    }

    /// Whether a walk that goes down from the checkout's top leaves the absolute folder `folder`
    /// out whole: a tool's root or a name that `.fastignore` takes out. It reads nothing, and
    /// it holds for a folder that may hold a file Git lists. A caller that lists the folder and
    /// sees a cache's tag in it asks [`tagged`].
    pub fn prune(&self, folder: &Path) -> bool {
        self.prune_by(folder, |own| {
            self.folder(own).or_else(|| self.named(own, false))
        })
    }

    /// [`Outputs::prune`] for a folder that the caller knows Git ignores, where a name on the list
    /// of caches and what a build makes prove it too.
    pub fn prune_ignored(&self, folder: &Path) -> bool {
        self.prune_by(folder, |own| self.folder(own).or_else(|| self.ignored(own)))
    }

    /// Whether a build makes everything in `folder`, relative to the checkout's top.
    pub fn makes_all(&self, folder: &Path) -> bool {
        self.made(&folder.join(ANY))
    }

    /// A read audit must see unexpected reads inside tool roots and tagged
    /// folders. Keep explicit exclusions, and named caches and what a build
    /// makes where Git lists no source.
    pub fn prune_for_audit(&self, path: &Path, listed: bool) -> bool {
        self.exclude.skips(path, true)
            || !listed
                && !self.exclude.may_keep_below(path)
                && (path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(cache_name)
                    || self.made(path))
    }

    fn prune_by(&self, folder: &Path, inside: impl Fn(&Path) -> Option<Proof>) -> bool {
        match folder.strip_prefix(&self.top) {
            Ok(own) => !self.exclude.may_keep_below(own) && inside(own).is_some(),
            Err(_) => self.elsewhere.iter().any(|root| folder.starts_with(root)),
        }
    }

    /// The proofs that hold for any path: a tool's root and `.fastignore`.
    fn folder(&self, path: &Path) -> Option<Proof> {
        self.exclude.skips(path, true).then_some(Proof::Excluded)
    }

    fn named(&self, path: &Path, dir: bool) -> Option<Proof> {
        let decision = self.exclude.decide(path, dir);
        if decision == IgnoreDecision::Kept {
            return None;
        }
        if self.roots.iter().any(|root| path.starts_with(root)) {
            return Some(Proof::Tool);
        }
        (decision == IgnoreDecision::Skipped).then_some(Proof::Excluded)
    }

    /// The proof for the ignored `path`, where `names` are the names of it that may be a cache's.
    fn ignored_by(&self, (path, dir): (&Path, bool), names: &Path) -> Option<Proof> {
        if let Some(proof) = self.named(path, dir) {
            return Some(proof);
        }
        let names = names.components().filter_map(|part| match part {
            Component::Normal(name) => name.to_str(),
            _ => None,
        });
        if names.into_iter().any(cache_name) {
            return Some(Proof::Cache);
        }
        // A folder of which a build makes everything is an output however the glob is written.
        let made = self.made(path) || dir && self.makes_all(path);
        made.then_some(Proof::Made).or_else(|| self.note(path))
    }

    fn note(&self, path: &Path) -> Option<Proof> {
        self.is_note(path).then_some(Proof::Note)
    }

    /// Whether CTest wrote the file at `path`, relative to the checkout's top, for itself.
    pub(crate) fn is_note(&self, path: &Path) -> bool {
        ctest_note(&self.top.join(path))
    }

    fn made(&self, path: &Path) -> bool {
        let made = |globs: &GlobScope| {
            path.strip_prefix(&self.project)
                .is_ok_and(|own| globs.includes(own))
        };
        self.made.as_ref().is_some_and(made)
    }

    /// Whether the folder at the absolute path `folder` holds a tag, read once.
    fn tagged(&self, folder: &Path) -> bool {
        let mut tags = self.tags.lock().unwrap_or_else(PoisonError::into_inner);
        *tags
            .entry(folder.to_owned())
            .or_insert_with(|| tagged(folder))
    }
}

/// Whether the folder `folder` holds a cache tag that begins with the tag's signature, as the
/// tag's own definition asks. One that cannot be read is no tag.
pub fn tagged(folder: &Path) -> bool {
    cache_tag(folder).is_some()
}

/// Whether `name` is one of the shared list of caches.
pub fn cache_name(name: &str) -> bool {
    CACHES.iter().any(|group| group.contains(&name))
}

/// Whether the config takes out one of the path's names.
pub(crate) fn excluded(exclude: &fastgate_workspace::config::FastIgnore, path: &Path) -> bool {
    exclude.skips(path, false)
}

/// `root` with its links resolved as far as it exists, and the rest as named. A root with `..`
/// in the part that does not exist yet cannot be placed, so it is no root.
pub fn resolved(root: &Path) -> Option<PathBuf> {
    if !root.is_absolute() {
        return None;
    }
    let mut rest = Vec::new();
    for folder in root.ancestors() {
        if let Ok(real) = fastgate_base::path::canonical(folder) {
            return Some(
                rest.into_iter()
                    .rev()
                    .fold(real, |path, name| path.join(name)),
            );
        }
        match folder.components().next_back() {
            Some(Component::Normal(name)) => rest.push(name),
            _ => return None,
        }
    }
    None
}

#[cfg(test)]
mod tests;
