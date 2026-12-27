//! What a configure call read and CMake tells no build tool: the lines a project takes from a file,
//! a file it looks for, the names a pattern finds, and all that a program it starts may read. A
//! change there calls for a new configure, which neither Make nor Ninja would ask for.

mod promise;
mod trace;

pub(crate) use promise::Promise;

use crate::changes::{Configure, Moment, Stamp, walk};
use fastgate_base::fs::beneath::readable;
use fastgate_reuse::compiled::{CompiledDigest, CompiledInputs};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

/// The arguments that make CMake write each command it runs to `file`.
pub(crate) fn trace_to(file: &Path) -> [String; 3] {
    [
        "--trace-expand".to_owned(),
        "--trace-format=json-v1".to_owned(),
        format!("--trace-redirect={}", file.display()),
    ]
}

/// A checkout at one moment: every file below it with its stamp, the links among them, and the
/// project's promise of what a configure's programs read, with what is at the paths it looks at.
pub(crate) struct Tree {
    files: BTreeMap<PathBuf, Option<Stamp>>,
    links: BTreeSet<PathBuf>,
    promise: Option<Promise>,
    /// `None` when a path it looks at cannot be told, such as one through a link.
    looked: Option<String>,
}

pub(crate) fn tree(root: &Path, promise: Option<&Promise>) -> Result<Tree, String> {
    let looked = promise.and_then(|promise| promise::looked(root, promise));
    let mut files = BTreeMap::new();
    let mut links = BTreeSet::new();
    walk(root, &mut |path, meta| {
        if meta.file_type().is_symlink() {
            links.insert(path.clone());
        }
        files.insert(path, Stamp::of_meta(&meta));
    })?;
    Ok(Tree {
        files,
        links,
        promise: promise.cloned(),
        looked,
    })
}

/// What one configure call asked for, as it found it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Asked {
    /// Each file or folder, `None` when there was none.
    files: BTreeMap<String, Option<Stamp>>,
    /// Literal EXISTS calls inside the checkout, by absolute operand and read access.
    #[serde(default)]
    probes: BTreeMap<PathBuf, bool>,
    /// The hash of the names below a folder, and whether those of its folders count too.
    names: BTreeMap<String, (bool, String)>,
    /// The hash of the whole checkout, or of what `promise` names, when a program that the project
    /// starts was pointed at it.
    tree: Option<String>,
    /// What the project promised such programs read, when it did.
    #[serde(default)]
    promise: Option<Promise>,
    /// The files that the call wrote itself, which `tree` leaves out.
    written: BTreeSet<PathBuf>,
}

/// The folders whose files are not the project's input: its build folder, CMake's own files, which a
/// change of CMake replaces, and the kernel's account of the machine, whose files are new at every
/// look. The devices are no such folder, because a RAM disk with ordinary files lies among them.
pub(crate) struct Own<'a> {
    pub root: &'a Path,
    pub build: &'a Path,
    pub cmake: Option<&'a Path>,
}

impl Own<'_> {
    fn counts(&self, path: &Path) -> bool {
        let machine = ["/proc", "/sys"];
        !path.starts_with(self.build)
            && !self.cmake.is_some_and(|cmake| path.starts_with(cmake))
            && !machine.iter().any(|folder| path.starts_with(folder))
    }
}

impl Asked {
    /// What the call asked for that started at `started` and wrote `trace`. `before` are the
    /// checkout's files as they were then.
    pub(crate) fn read(
        trace: &Path,
        own: &Own<'_>,
        started: Moment,
        mut before: Tree,
    ) -> Result<Self, String> {
        let mut seen = trace::read(trace, own.root, own.cmake)?;
        let mut asked = Self {
            probes: take_probes(&mut seen, own, &before, started),
            ..Self::default()
        };
        for path in seen.read.iter().filter(|path| own.counts(path)) {
            let stamp = Stamp::of(path);
            // Changed while the call ran, so which of its contents the call read is not known.
            let late = stamp.is_some_and(|stamp| stamp.touched_since(started));
            let known = if late && !seen.written.contains(path) {
                Some(Stamp::UNKNOWN)
            } else {
                stamp
            };
            asked.files.extend(text(path).map(|path| (path, known)));
        }
        for (folder, deep) in seen.listed.iter().filter(|(folder, _)| own.counts(folder)) {
            let names = (*deep, names(folder, *deep));
            asked.names.extend(text(folder).map(|path| (path, names)));
        }
        if seen.starts {
            before.files.retain(|path, _| !seen.written.contains(path));
            asked.tree = Some(promise::hash(&before, own.root));
            asked.promise = before.promise;
            asked.written = seen.written;
        }
        Ok(asked)
    }

    /// What the files as they are now ask of the next configure call.
    pub(crate) fn configure(
        &self,
        root: &Path,
        promise: Option<&Promise>,
    ) -> Result<Configure, String> {
        let moved = |(path, then): (&String, &Option<Stamp>)| Stamp::of(Path::new(path)) != *then;
        // The cache keeps what the project set from the old contents.
        let changed = |(path, then): (&PathBuf, &bool)| readable(root, path).ok() != Some(*then);
        if self.files.iter().any(moved) || self.probes.iter().any(changed) {
            return Ok(Configure::FreshCache);
        }
        let renamed = |(folder, (deep, then)): (&String, &(bool, String))| {
            names(Path::new(folder), *deep) != *then
        };
        if self.names.iter().any(renamed) {
            return Ok(Configure::Again);
        }
        if let Some(then) = &self.tree {
            // What the project promises now is what the next call's programs may read. Those may
            // have set a cached value from what they read, so the cache goes too.
            if self.promise.as_ref() != promise {
                return Ok(Configure::FreshCache);
            }
            let mut now = tree(root, promise)?;
            now.files.retain(|path, _| !self.written.contains(path));
            if promise::hash(&now, root) != *then {
                return Ok(Configure::FreshCache);
            }
        }
        Ok(Configure::Keep)
    }

    /// A compiler or another configure input may already have supplied stronger evidence.
    pub(crate) fn add_probes(&self, compiled: &mut CompiledInputs) {
        for (path, answer) in &self.probes {
            compiled
                .files
                .entry(path.clone())
                .or_insert(CompiledDigest::Readable(*answer));
        }
    }

    /// The files that the call read, which a pass rests on too.
    pub(crate) fn files_read(&self) -> impl Iterator<Item = &String> {
        self.files.keys().filter(|path| Path::new(path).is_file())
    }
}

/// Keep a byte stamp for a read, a writer, an unobserved child or a path that
/// could have changed during configure. Never infer a probe from a filename.
fn take_probes(
    seen: &mut trace::Seen,
    own: &Own<'_>,
    before: &Tree,
    started: Moment,
) -> BTreeMap<PathBuf, bool> {
    let mut probes = BTreeMap::new();
    for path in std::mem::take(&mut seen.probes) {
        if seen.read.contains(&path) || !own.counts(&path) {
            continue;
        }
        let old = before.files.get(&path);
        if !seen.starts
            && !seen.written.contains(&path)
            && let Ok(answer) = readable(own.root, &path)
            && stable(&path, old, answer, started)
        {
            probes.insert(path, answer);
        } else {
            seen.read.insert(path);
        }
    }
    probes
}

/// The checkout walk lists files. A folder needs its own proof that it
/// predates configure, since a newly created one could reverse a missing answer.
fn stable(path: &Path, old: Option<&Option<Stamp>>, answer: bool, started: Moment) -> bool {
    match old {
        Some(Some(stamp)) => {
            answer && !stamp.touched_since(started) && Stamp::of(path) == Some(*stamp)
        }
        Some(None) => false,
        None if !answer => true,
        None => fs::symlink_metadata(path).is_ok_and(|meta| {
            meta.is_dir()
                && fastgate_base::fs::file::changed(&meta)
                    .is_some_and(|when| !crate::changes::since(when, started))
        }),
    }
}

/// A name that is not UTF-8 cannot stand in a trace.
fn text(path: &Path) -> Option<String> {
    path.to_str().map(str::to_owned)
}

/// The hash of the names in `folder`, with those below its folders when `deep`.
fn names(folder: &Path, deep: bool) -> String {
    let mut names: BTreeSet<OsString> = BTreeSet::new();
    if deep {
        let _ = walk(folder, &mut |path, _| {
            names.insert(path.into());
        });
    } else if let Ok(entries) = fs::read_dir(folder) {
        names.extend(entries.flatten().map(|entry| entry.file_name()));
    }
    let mut hash = Sha256::new();
    for name in names {
        hash.update(name.as_encoded_bytes());
        hash.update([0]);
    }
    fastgate_base::hex::encode(hash.finalize())
}

pub(super) fn hash_tree(files: &BTreeMap<PathBuf, Option<Stamp>>) -> String {
    let mut hash = Sha256::new();
    for (path, stamp) in files {
        hash.update(path.as_os_str().as_encoded_bytes());
        hash.update(format!("\0{stamp:?}\0"));
    }
    fastgate_base::hex::encode(hash.finalize())
}

#[cfg(test)]
mod tests;
