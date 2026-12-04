//! Where each asked path belongs: a tool, a lane's artifacts, the checkout, a directory above it,
//! the home, the host or the run's private scratch. A label names its root and the path below it.
//! Equal answers give equal keys in any checkout.
//!
//! A path belongs to the root whose directory is the deepest one it lies under. The directories
//! above the checkout are `up` roots, counted in steps, from the checkout's parent up to, but not
//! including, the home when the checkout is inside it, or `/` otherwise. So a module search that
//! climbs out of a slot names `up:1/node_modules`, never the slot, and a path at or above the home
//! keeps the same label whatever depth the checkout is at.

use crate::Refusal;
use fastgate_answer::Root as Pinned;
use fastgate_tree::{Label, MAX_DEPTH, Root};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// What a unit's adapter certifies for its pinned tool and mode. No adapter certifies anything yet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Certified {
    /// The verdict does not depend on the checkout's path, inode numbers, times or listing order,
    /// so a pass with portable answers is strict and shared across worktrees.
    pub portable: bool,
    /// The tool keeps its path arguments and descriptors stable while a call is in flight, so a
    /// call that returned no descriptor still names the object the kernel resolved.
    pub stable_paths: bool,
}

/// The roots a walk places paths under. Every one is a canonical directory: absolute, plain names
/// only, and no link on the way, so a resolved path lies under it exactly when its spelling does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Roots {
    checkout: PathBuf,
    home: Option<PathBuf>,
    named: Vec<(Root, PathBuf)>,
    /// Every root with its directory, deepest first, ties in the order tool, artifact, checkout,
    /// up, home, host, scratch.
    bases: Vec<(Root, PathBuf)>,
}

impl Roots {
    pub fn new(checkout: &Path) -> Result<Self, Refusal> {
        canonical(checkout)?;
        let mut roots = Self {
            checkout: checkout.to_owned(),
            home: None,
            named: Vec::new(),
            bases: Vec::new(),
        };
        roots.order()?;
        Ok(roots)
    }

    /// The account's home, the root of what is not the checkout's, a tool's or an artifact's.
    pub fn with_home(mut self, home: &Path) -> Result<Self, Refusal> {
        canonical(home)?;
        self.home = Some(home.to_owned());
        self.order()?;
        Ok(self)
    }

    /// A verified tool installation, named as its root's class spells it.
    pub fn with_tool(self, name: &str, path: &Path) -> Result<Self, Refusal> {
        self.with_named(Root::tool(name)?, path)
    }

    /// The directory where a build lane keeps its outputs, the tool's declared scratch.
    pub fn with_artifacts(self, lane: &str, path: &Path) -> Result<Self, Refusal> {
        self.with_named(Root::artifact(lane)?, path)
    }

    /// A private scratch directory whose ownership and lifetime the runner verifies.
    pub fn with_scratch(self, path: &Path) -> Result<Self, Refusal> {
        self.with_named(Root::Scratch, path)
    }

    fn with_named(mut self, root: Root, path: &Path) -> Result<Self, Refusal> {
        canonical(path)?;
        if self.named.iter().any(|(named, _)| *named == root) {
            return Err(Refusal::DuplicateRoot {
                class: root.class(),
            });
        }
        self.named.push((root, path.to_owned()));
        self.order()?;
        Ok(self)
    }

    pub fn checkout(&self) -> &Path {
        &self.checkout
    }

    pub fn has_artifacts(&self) -> bool {
        self.artifact_dirs().next().is_some()
    }

    pub(crate) fn artifact_dirs(&self) -> impl Iterator<Item = &Path> {
        self.named
            .iter()
            .filter_map(|(root, path)| matches!(root, Root::Artifact(_)).then_some(path.as_path()))
    }

    /// The directory of `root`, when it is one of these roots.
    pub fn place(&self, root: &Root) -> Option<&Path> {
        self.bases
            .iter()
            .find(|(held, _)| held == root)
            .map(|(_, path)| path.as_path())
    }

    /// The label of an absolute path the walk resolved, which holds no link, `.` or `..`.
    pub(crate) fn label(&self, path: &Path) -> Result<Label, Refusal> {
        let (root, base) = self
            .bases
            .iter()
            .find(|(_, base)| path.starts_with(base))
            .expect("every absolute path lies under the host root");
        let below = path.strip_prefix(base).expect("the base is a prefix");
        Ok(Label::new(root.clone(), below.as_os_str().as_bytes())?)
    }

    /// Whether `path` is the checkout or a directory above it. Walking through one is where the
    /// checkout is, which every checkout differs in, so it is not a question about the tree.
    pub(crate) fn above_checkout(&self, path: &Path) -> bool {
        self.checkout.starts_with(path)
    }

    /// Whether `path` lies in a build lane's artifacts, the tools' declared scratch.
    pub(crate) fn in_artifacts(&self, path: &Path) -> bool {
        self.artifact_dirs().any(|base| path.starts_with(base))
    }

    fn order(&mut self) -> Result<(), Refusal> {
        let mut bases = self.named.clone();
        bases.push((Root::Checkout, self.checkout.clone()));
        bases.extend(self.ups()?);
        bases.extend(self.home.iter().map(|home| (Root::Home, home.clone())));
        bases.push((Root::Host, PathBuf::from("/")));
        let mut seen = std::collections::BTreeSet::new();
        if let Some((_, path)) = bases.iter().find(|(_, path)| !seen.insert(path)) {
            return Err(Refusal::SharedRoot { path: path.clone() });
        }
        bases
            .sort_by_key(|(root, path)| (std::cmp::Reverse(path.components().count()), rank(root)));
        self.bases = bases;
        Ok(())
    }

    /// The directories above the checkout, below the home when the checkout is inside it, or
    /// below `/`, at most 64 of them.
    fn ups(&self) -> Result<Vec<(Root, PathBuf)>, Refusal> {
        let stop = match &self.home {
            Some(home) if self.checkout.starts_with(home) && &self.checkout != home => home,
            _ => Path::new("/"),
        };
        let above = self.checkout.ancestors().skip(1);
        let mut ups = Vec::new();
        for (steps, path) in (1..=MAX_DEPTH).zip(above.take_while(|path| *path != stop)) {
            ups.push((Root::up(steps)?, path.to_owned()));
        }
        Ok(ups)
    }
}

fn rank(root: &Root) -> u8 {
    match root {
        Root::Tool(_) => 0,
        Root::Artifact(_) => 1,
        Root::Checkout => 2,
        Root::Up(_) => 3,
        Root::Home => 4,
        Root::Host => 5,
        Root::Scratch => 6,
    }
}

/// Pinning a directory refuses any path that is not absolute, holds `.` or `..`, or passes
/// through a link.
fn canonical(path: &Path) -> Result<(), Refusal> {
    Pinned::pin(path).map(drop).map_err(|why| Refusal::Root {
        path: path.to_owned(),
        why: why.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn scratch_is_a_named_root_beneath_the_home() {
        let runtime = std::env::var_os("FG_TEST_RUNTIME").expect("fixture runtime");
        fs::create_dir_all(&runtime).unwrap();
        let fixture = tempfile::tempdir_in(runtime).unwrap();
        let home = fixture.path().join("home");
        let checkout = home.join("checkout");
        let scratch = home.join("scratch");
        for directory in [&checkout, &scratch] {
            fs::create_dir_all(directory).unwrap();
        }
        let roots = Roots::new(&checkout).unwrap().with_home(&home).unwrap();
        let alias = home.join("alias");
        symlink(&scratch, &alias).unwrap();
        assert!(roots.clone().with_scratch(&alias).is_err());
        assert!(roots.clone().with_scratch(&home).is_err());
        let roots = roots.with_scratch(&scratch).unwrap();
        assert_eq!(roots.place(&Root::Scratch), Some(scratch.as_path()));
        let label = roots.label(&scratch.join("answer")).unwrap();
        assert_eq!(label, Label::new(Root::Scratch, b"answer").unwrap());
        assert!(matches!(
            roots.with_scratch(&checkout),
            Err(Refusal::DuplicateRoot { class }) if class == "scratch"
        ));
    }
}
