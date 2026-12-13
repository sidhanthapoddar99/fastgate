//! What stands in the key for the files that Git ignores.
//!
//! An installed package folder counts by what its package manager wrote down. A folder of build
//! output counts file by file, and so do the ignored files that lie beside listed ones. Every other
//! ignored folder is only named, so a message can say that nobody watches it.

mod built;
mod installed;

use super::git::Tree;
use super::list::excluded;
use super::seen::Look;
use super::stamp::unreadable;
use super::{Changed, Files, Stop, scan::look};
use crate::Unkeyable;
use crate::key::feed;
use built::Output;
use fastgate_base::fs::file::is_absent;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

/// Files that tools and editors leave, and that no test reads.
const NOISE: &[&str] = &[".log", ".pyc", ".pyo", ".tsbuildinfo", ".swp", ".swo", "~"];

/// The ignored state that one runner's tests can see. A runner asks only for what its tests read,
/// so a Rust target keeps its pass in a worktree with no `node_modules`.
#[derive(Clone, Debug, Default)]
pub struct Wanted {
    pub node: bool,
    pub python: bool,
    pub vendor: bool,
    pub built: bool,
    pub loose: Loose,
    /// Ignored files and folders that the config names, relative to the checkout's top. They count
    /// as build output does.
    pub also: BTreeSet<PathBuf>,
}

/// Which ignored files count, of those that lie in a folder with listed files.
#[derive(Clone, Debug, Default)]
pub enum Loose {
    #[default]
    None,
    /// Only those in these folders, relative to the checkout's top.
    Within(Vec<PathBuf>),
    All,
}

pub struct Ignored {
    wanted: Wanted,
    installed: Digests,
    files: Digests,
    /// Ignored folders that are not in the key, sorted.
    pub unwatched: Vec<PathBuf>,
    /// Credential files that count by size and time, because fastgate never opens one.
    pub unopened: Vec<PathBuf>,
}

type Digests = BTreeMap<String, [u8; 32]>;

impl Files {
    /// The ignored state of this look's checkout, as `wanted` asks for it.
    pub fn ignored(&self, wanted: &Wanted, until: Instant) -> Result<Ignored, Unkeyable> {
        let look = look(&self.root, &self.exclude, until);
        Ok(collect(&self.trees, wanted, look)?)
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

    /// Looks again at the same checkout. Content decides here, so a test that writes the same
    /// report on every run keeps its pass.
    pub fn again(&self, files: &Files, until: Instant) -> Result<(), Changed> {
        let look = look(&files.root, &files.exclude, until);
        let now = collect(&files.trees, &self.wanted, look)?;
        let mut changed = moved(&self.installed, &now.installed);
        changed.extend(moved(&self.files, &now.files));
        Changed::none_of(changed)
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

fn collect(trees: &[Tree], wanted: &Wanted, look: Look) -> Result<Ignored, Stop> {
    let mut installed = Digests::new();
    let mut unwatched = Vec::new();
    let mut output = named(&look, wanted)?;
    let mut ignored = Vec::new();
    for tree in trees {
        let paths = tree.ignored(look.until)?.into_iter();
        ignored.extend(paths.map(|path| tree.prefix.clone() + &path));
    }
    for path in ignored {
        let (path, folder) = match path.strip_suffix('/') {
            Some(folder) => (folder.to_owned(), true),
            None => (path, false),
        };
        // A worktree often links its packages to those of another one.
        let folder = folder || fs::metadata(look.root.join(&path)).is_ok_and(|meta| meta.is_dir());
        if wanted.also.contains(Path::new(&path)) || excluded(&look.exclude, path.as_ref()) {
            continue;
        }
        if !folder {
            if wanted.loose.takes(&path) && !noise(&path) {
                output.loose.push(path);
            }
        } else if wanted.built && built_name(name(&path)) {
            output.folders.push(path);
        } else {
            let found = packages(&look, wanted, &path, &mut output.folders)?;
            if found.is_empty() {
                unwatched.push(PathBuf::from(path));
            }
            installed.extend(found);
        }
    }
    unwatched.sort_unstable();
    let (files, unopened) = output.read(&Arc::new(look))?;
    Ok(Ignored {
        wanted: wanted.clone(),
        installed,
        files,
        unwatched,
        unopened,
    })
}

/// The ignored files and folders that the config names, where they are there.
fn named(look: &Look, wanted: &Wanted) -> Result<Output, Stop> {
    let mut output = Output::default();
    for path in &wanted.also {
        let path = fastgate_base::path::slashes(path)
            .ok_or_else(|| Stop::Refused(format!("`{}` is not UTF-8", path.display())))?;
        match fs::metadata(look.root.join(&path)) {
            Ok(meta) if meta.is_dir() => output.folders.push(path),
            Ok(_) => output.loose.push(path),
            Err(why) if is_absent(&why) => {}
            Err(why) => return Err(unreadable(&path, &why)),
        }
    }
    Ok(output)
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

impl Loose {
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
