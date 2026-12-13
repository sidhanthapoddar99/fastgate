//! What stands in the key for the files that Git ignores.
//!
//! An installed package folder counts by what its package manager wrote down. A folder of build
//! output counts file by file, and so do the ignored files that lie beside listed ones. Every other
//! ignored folder is only named, so a message can say that nobody watches it.

mod built;
mod installed;

use super::list::excluded;
use super::scan::look;
use super::seen::Look;
use super::{Files, Stop};
use crate::Unkeyable;
use crate::globs::GlobScope;
use crate::key::feed;
use built::Output;
use fastgate_workspace::select::Pattern;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

/// Files that tools and editors leave, and that no test reads.
const NOISE: &[&str] = &[".log", ".pyc", ".pyo", ".tsbuildinfo", ".swp", ".swo", "~"];

/// The ignored state that one runner's tests can see. A runner asks only for what its tests read,
/// so a Rust target keeps its pass in a worktree with no `node_modules`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wanted {
    pub node: bool,
    pub python: bool,
    pub vendor: bool,
    /// The folders of build output that count.
    pub built: Where,
    /// The ignored files that count of those that lie beside listed ones.
    pub loose: Where,
    /// The project's folder, relative to the checkout's top. The globs below begin there.
    pub project: PathBuf,
    /// Ignored files and folders that the config names. They count as build output does, also
    /// where an excluded name lies on the way.
    pub also: Vec<Pattern>,
    /// What the steps before the target write. Their inputs stand for it, so it does not count.
    pub made: Vec<Pattern>,
}

/// Where in the checkout an ignored path counts.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Where {
    #[default]
    None,
    /// Only in these folders, relative to the checkout's top.
    Within(Vec<PathBuf>),
    All,
}

pub struct Ignored {
    installed: Digests,
    files: Digests,
    /// Ignored folders that are not in the key, sorted.
    pub unwatched: Vec<PathBuf>,
    /// Credential files that count by size and time, because fastgate never opens one.
    pub unopened: Vec<PathBuf>,
}

type Digests = BTreeMap<String, [u8; 32]>;

/// What Git ignored in a checkout at one moment, so that several questions about that moment ask
/// Git once.
pub struct Entries(Vec<Entry>);

struct Entry {
    /// Relative to the checkout's top.
    path: String,
    folder: bool,
}

impl Files {
    /// Asks Git what it ignores now.
    pub fn ignored_entries(&self, until: Instant) -> Result<Entries, Unkeyable> {
        let mut entries = Vec::new();
        for tree in &self.trees {
            for path in tree.ignored(until)? {
                let path = tree.prefix.clone() + &path;
                let (path, folder) = match path.strip_suffix('/') {
                    Some(folder) => (folder.to_owned(), true),
                    // A worktree often links its packages to those of another one.
                    None => (path.clone(), self.root.join(&path).is_dir()),
                };
                entries.push(Entry { path, folder });
            }
        }
        Ok(Entries(entries))
    }

    /// The ignored state of this look's checkout, as `wanted` asks for it.
    pub fn ignored(
        &self,
        entries: &Entries,
        wanted: &Wanted,
        until: Instant,
    ) -> Result<Ignored, Unkeyable> {
        let look = look(&self.root, &self.exclude, until);
        let globs = Globs::of(wanted)?;
        Ok(collect(entries, wanted, globs, look)?)
    }
}

impl Ignored {
    /// The digest of the installed packages.
    pub fn installed(&self) -> [u8; 32] {
        digest(&self.installed)
    }

    /// The digest of the build output and the loose files.
    pub fn files(&self) -> [u8; 32] {
        digest(&self.files)
    }

    /// The paths that a later look at the same checkout found otherwise. Content decides here, so
    /// a test that writes the same report on every run keeps its pass.
    pub fn moved(&self, now: &Self) -> Vec<PathBuf> {
        let mut changed = moved(&self.installed, &now.installed);
        changed.extend(moved(&self.files, &now.files));
        changed
    }
}

fn digest(digests: &Digests) -> [u8; 32] {
    let mut hash = Sha256::new();
    for (path, digest) in digests {
        feed(&mut hash, path.as_bytes(), digest);
    }
    hash.finalize().into()
}

fn moved(was: &Digests, now: &Digests) -> Vec<PathBuf> {
    let paths: BTreeSet<&String> = was.keys().chain(now.keys()).collect();
    let moved = paths
        .into_iter()
        .filter(|path| was.get(*path) != now.get(*path));
    moved.map(PathBuf::from).collect()
}

/// The globs of a [`Wanted`], for paths relative to the checkout's top.
struct Globs {
    project: PathBuf,
    also: GlobScope,
    made: GlobScope,
}

impl Globs {
    fn of(wanted: &Wanted) -> Result<Self, Unkeyable> {
        Ok(Self {
            project: wanted.project.clone(),
            also: GlobScope::new(&wanted.also)?,
            made: GlobScope::new(&wanted.made)?,
        })
    }

    fn inside<'p>(&self, path: &'p str) -> Option<&'p Path> {
        Path::new(path).strip_prefix(&self.project).ok()
    }

    /// The config names the path, or a folder above it.
    fn named(&self, path: &str) -> bool {
        self.inside(path)
            .is_some_and(|path| self.also.includes(path))
    }

    /// The config may name something below the folder.
    fn may_name_below(&self, folder: &str) -> bool {
        self.inside(folder)
            .is_some_and(|folder| self.also.can_contain(folder))
    }

    fn made(&self, path: &str) -> bool {
        self.inside(path)
            .is_some_and(|path| self.made.includes(path))
    }
}

fn collect(entries: &Entries, wanted: &Wanted, globs: Globs, look: Look) -> Result<Ignored, Stop> {
    let mut installed = Digests::new();
    let mut unwatched = Vec::new();
    let mut output = Output::default();
    for Entry { path, folder } in &entries.0 {
        if globs.made(path) {
            continue;
        }
        let named = globs.named(path);
        if !named && excluded(&look.exclude, path.as_ref()) {
            continue;
        }
        if !folder {
            if named || wanted.loose.takes(path) && !noise(path) {
                output.loose.push(path.clone());
            }
            continue;
        }
        if named || wanted.built.takes(path) && built_name(name(path)) {
            output.folders.push(path.clone());
            continue;
        }
        let partly = globs.may_name_below(path);
        if partly {
            output.partly.push(path.clone());
        }
        let found = packages(&look, wanted, path, &mut output.folders)?;
        if found.is_empty() && !partly {
            unwatched.push(PathBuf::from(path));
        }
        installed.extend(found);
    }
    unwatched.sort_unstable();
    let (files, unopened) = output.read(&Arc::new(look), &globs)?;
    Ok(Ignored {
        installed,
        files,
        unwatched,
        unopened,
    })
}

/// The packages installed in the folder at `path`, or none when the runner does not ask for it or
/// nothing in it says what it holds. Generated folders among them are added to `output`.
fn packages(
    look: &Look,
    wanted: &Wanted,
    path: &str,
    output: &mut Vec<String>,
) -> Result<Digests, Stop> {
    match name(path) {
        "node_modules" if wanted.node => installed::node(look, path, output),
        ".venv" | "venv" if wanted.python => installed::python(look, path),
        "vendor" if wanted.vendor => installed::vendor(look, path),
        _ => Ok(Digests::new()),
    }
}

impl Where {
    fn takes(&self, path: &str) -> bool {
        match self {
            Self::None => false,
            Self::Within(folders) => folders
                .iter()
                .any(|folder| Path::new(path).starts_with(folder)),
            Self::All => true,
        }
    }
}

/// A folder that holds what a build wrote.
#[rustfmt::skip]
fn built_name(name: &str) -> bool {
    matches!(name, "dist" | "build" | "out" | "lib" | "pkg" | "generated" | ".next" | ".output"
        | ".svelte-kit" | "_build" | "esm" | "cjs")
}

fn name(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

fn noise(path: &str) -> bool {
    let name = name(path);
    name == ".DS_Store"
        || name.starts_with(".coverage")
        || NOISE.iter().any(|ending| name.ends_with(ending))
}
