//! What the snapshots of one moment share. Several targets checked together list the checkout
//! once, ask Git for its ignored entries once, map its files through the selection model once and
//! stamp each input once, so their cost grows with the inputs, not with the targets. A snapshot that must prove nothing changed since an earlier
//! one takes a new `Listing`, because only a listing made after the earlier snapshot ended can see
//! a file added or edited during it.

use super::excludes::{Entries, GitIgnored};
use crate::Unkeyable;
use crate::input::{InputKind, InputStamp};
use crate::inventory::{Reached, map_paths, reached_by, text, unit_paths};
use fastgate_workspace::git::Repo;
use fastgate_workspace::select::Compiled;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};

/// The listing of one checkout at one moment, filled as the first snapshot asks for each part.
#[derive(Default)]
pub struct Listing<'a> {
    /// The selection model whose mapping of the listed files this listing keeps, when it keeps
    /// one. Held, so no other model can take its place while the listing lives.
    model: Option<&'a Compiled>,
    /// The listed files and what they reach through `model`.
    reached: OnceLock<Result<(BTreeSet<String>, Reached), Unkeyable>>,
    inventory: OnceLock<Result<Inventory, Unkeyable>>,
    ignored: OnceLock<(Repo, Result<Entries, Unkeyable>)>,
    /// Each stamp by the resolved root it is relative to, its path and its kind.
    stamps: Mutex<BTreeMap<(PathBuf, PathBuf, InputKind), InputStamp>>,
}

/// The checkout that holds a root and every file under it Git tracks or would add.
struct Inventory {
    root: PathBuf,
    repo: Repo,
    paths: Vec<String>,
}

impl<'a> Listing<'a> {
    /// A listing that also maps the listed files through `model` once.
    pub fn of(model: &'a Compiled) -> Self {
        Self {
            model: Some(model),
            ..Self::default()
        }
    }

    /// The paths that reach `units` among the listed files `git` and the `observed` ones. When
    /// `compiled` is this listing's model and the files are the ones it mapped, the kept mapping
    /// answers for them, and only observed paths Git does not list are mapped here. Any other set
    /// is mapped on its own.
    pub(super) fn mapped(
        &self,
        compiled: &Compiled,
        units: &BTreeSet<&str>,
        observed: BTreeSet<PathBuf>,
        git: &[String],
    ) -> Result<BTreeSet<PathBuf>, Unkeyable> {
        if self
            .model
            .is_some_and(|model| std::ptr::eq(model, compiled))
        {
            let kept = self.reached.get_or_init(|| {
                let listed: BTreeSet<String> = git.iter().cloned().collect();
                reached_by(compiled, listed.clone()).map(|reached| (listed, reached))
            });
            if let Ok((listed, reached)) = kept
                && git.len() == listed.len()
                && git.iter().all(|path| listed.contains(path))
            {
                let mut unlisted = BTreeSet::new();
                for path in observed {
                    let path = text(path)?;
                    if !listed.contains(&path) {
                        unlisted.insert(path);
                    }
                }
                let mut found = unit_paths(reached, units);
                if !unlisted.is_empty() {
                    found.extend(unit_paths(&reached_by(compiled, unlisted)?, units));
                }
                return Ok(found);
            }
        }
        map_paths(compiled, units, observed.into_iter(), git.to_vec())
    }

    /// The checkout and its files at `root`, listed once. A root other than the first one asked
    /// is listed on its own, so a listing never answers for another checkout.
    pub(super) fn inventory(
        &self,
        root: &Path,
        opened: Option<&Repo>,
    ) -> Result<(Repo, Vec<String>), Unkeyable> {
        let listed = self.inventory.get_or_init(|| {
            let _list = fastgate_base::trace::span("cache_checkout_list");
            crate::inventory::project_inventory(root, opened).map(|(repo, paths)| Inventory {
                root: root.to_owned(),
                repo,
                paths,
            })
        });
        match listed {
            Ok(listed) if listed.root == root => Ok((listed.repo.clone(), listed.paths.clone())),
            Ok(_) => crate::inventory::project_inventory(root, opened),
            Err(why) => Err(why.clone()),
        }
    }

    /// The ignored entries Git lists for `repo`, listed once. Another checkout's are listed on
    /// their own.
    pub(super) fn ignored(&self, repo: &Repo) -> Result<Entries, Unkeyable> {
        let (listed, entries) = self.ignored.get_or_init(|| {
            let _list = fastgate_base::trace::span("cache_checkout_list");
            (repo.clone(), GitIgnored::entries(repo))
        });
        if listed == repo {
            entries.clone()
        } else {
            GitIgnored::entries(repo)
        }
    }

    /// The stamp this listing already took of `path` as `kind`, relative to `root`.
    pub(super) fn stamp(&self, root: &Path, path: &Path, kind: InputKind) -> Option<InputStamp> {
        let key = (root.to_owned(), path.to_owned(), kind);
        let stamps = self.stamps.lock().unwrap_or_else(PoisonError::into_inner);
        stamps.get(&key).cloned()
    }

    /// Keeps the stamp of `path` as `kind`, relative to `root`, so the next snapshot of this
    /// moment takes it instead of reading the file again.
    pub(super) fn keep(&self, root: &Path, path: PathBuf, kind: InputKind, stamp: &InputStamp) {
        let key = (root.to_owned(), path, kind);
        let mut stamps = self.stamps.lock().unwrap_or_else(PoisonError::into_inner);
        stamps.insert(key, stamp.clone());
    }
}
