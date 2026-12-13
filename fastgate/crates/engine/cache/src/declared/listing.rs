//! What the snapshots of one moment share, across threads. Several targets checked together list
//! the checkout once, ask Git for its ignored entries once, map its files through the selection
//! model once and claim one cell per input so no file is stamped twice. A snapshot that must prove
//! nothing changed since an earlier one takes a fresh `Listing` via [`Listing::next`] after every
//! earlier snapshot has ended: it reads the disk, Git and every stamp again, keeping only the
//! earlier selection mapping when the model is the same and the fresh file list is equal.

use super::excludes::{Entries, GitIgnored};
use super::refusal;
use crate::Unkeyable;
use crate::input::{InputKind, InputStamp};
use crate::inventory::{Reached, map_paths, reached_by, text, unit_paths};
use fastgate_base::fs::file::is_absent;
use fastgate_workspace::git::Repo;
use fastgate_workspace::select::Compiled;
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

/// An entry of the checkout's list that is no plain file.
#[derive(Clone, Copy)]
pub(super) enum Unusual {
    Link,
    /// A submodule or a nested repository, none of whose files the checkout lists.
    Folder,
}

type Unusuals = Arc<Vec<(PathBuf, Unusual)>>;
type UnusualCell = Arc<OnceLock<Result<Unusuals, Unkeyable>>>;
type StampKey = (PathBuf, PathBuf, InputKind);
pub(crate) type StampCell = Arc<OnceLock<Result<InputStamp, Unkeyable>>>;
type Mapped = Arc<(BTreeSet<String>, Reached)>;

/// The entries of `inventory`, the files Git lists with `/` between names, that are `folder` or lie
/// below it. A workspace has a folder per package, so each entry costs one text comparison.
pub(super) fn below<'i>(
    inventory: &'i [String],
    folder: &Path,
) -> impl Iterator<Item = &'i String> {
    let names = folder.components().map(|name| name.as_os_str().to_str());
    let folder = names
        .collect::<Option<Vec<_>>>()
        .map(|names| names.join("/"));
    inventory.iter().filter(move |entry| {
        // A folder whose name is not text holds no entry of the list, which is all text.
        folder.as_ref().is_some_and(|folder| {
            let rest = entry.strip_prefix(folder.as_str());
            folder.is_empty() || rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
    })
}

/// The inputs one snapshot claimed from a listing: those it was first to register (`owned`) and
/// those another snapshot already registered (`shared`), plus a turn index that spreads concurrent
/// helpers across `shared`.
pub(super) struct Claimed {
    pub(super) owned: Vec<(PathBuf, InputKind, StampCell)>,
    pub(super) shared: Vec<(PathBuf, InputKind, StampCell)>,
    pub(super) turn: usize,
}

/// The listing of one checkout at one moment, filled as concurrent snapshots ask for each part.
#[derive(Default)]
pub struct Listing<'a> {
    /// The selection model whose mapping of the listed files this listing keeps, when it keeps
    /// one. Held, so no other model can take its place while the listing lives.
    model: Option<&'a Compiled>,
    /// A mapping kept from an earlier listing of `model`, reused only when the fresh file list
    /// equals its listed set.
    prior_reached: Option<Mapped>,
    /// The listed files and what they reach through `model`.
    reached: OnceLock<Result<Mapped, Unkeyable>>,
    inventory: OnceLock<Result<Inventory, Unkeyable>>,
    ignored: OnceLock<(Repo, Result<Entries, Unkeyable>)>,
    /// The links and nested repositories in each folder that targets derived, by resolved root.
    unusual: Mutex<BTreeMap<(PathBuf, PathBuf), UnusualCell>>,
    /// One cell per resolved root, path and kind, so concurrent snapshots share each stamp without
    /// stamping any file twice.
    stamps: Mutex<BTreeMap<StampKey, StampCell>>,
    /// Counts snapshots that share cells already registered by another snapshot, so concurrent
    /// helpers enter the shared list from different offsets instead of queuing on one cell.
    shared_turns: AtomicUsize,
    #[cfg(test)]
    stamp_calls: AtomicUsize,
    #[cfg(test)]
    mapped_paths: AtomicUsize,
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

    /// A fresh listing made after an earlier moment ended: checkout inventory, ignored entries and
    /// every file stamp are read from disk again, while the earlier pure mapping is carried forward
    /// to reuse only if the model is the same and the fresh file list is equal.
    pub fn next(self) -> Self {
        let prior_reached = self.reached.into_inner().and_then(Result::ok);
        Self {
            model: self.model,
            prior_reached,
            ..Self::default()
        }
    }

    /// The paths that reach `units` among the listed files `git` and the `observed` ones. When
    /// `compiled` is this listing's model and the files are the ones it mapped (or carried from an
    /// equal earlier listing), the kept mapping answers for them, and only observed paths Git does
    /// not list are mapped here. Any other set is mapped on its own.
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
                if let Some(prior) = &self.prior_reached
                    && same_list(git, &prior.0)
                {
                    return Ok(Arc::clone(prior));
                }
                let listed: BTreeSet<String> = git.iter().cloned().collect();
                self.record_mapped(listed.len());
                reached_by(compiled, listed.clone()).map(|reached| Arc::new((listed, reached)))
            });
            if let Ok(mapped) = kept
                && same_list(git, &mapped.0)
            {
                let (listed, reached) = mapped.as_ref();
                let mut unlisted = BTreeSet::new();
                for path in observed {
                    let path = text(path)?;
                    if !listed.contains(&path) {
                        unlisted.insert(path);
                    }
                }
                let mut found = unit_paths(reached, units);
                if !unlisted.is_empty() {
                    self.record_mapped(unlisted.len());
                    found.extend(unit_paths(&reached_by(compiled, unlisted)?, units));
                }
                return Ok(found);
            }
        }
        self.record_mapped(git.len() + observed.len());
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

    /// The links and nested repositories that `inventory`, the list of the files at `root`, holds
    /// below `folder`. Each folder is looked at once, however many targets derive it.
    pub(super) fn unusual(
        &self,
        root: &Path,
        folder: &Path,
        inventory: &[String],
    ) -> Result<Unusuals, Unkeyable> {
        let key = (root.to_owned(), folder.to_owned());
        let cell = {
            let mut folders = self.unusual.lock().unwrap_or_else(PoisonError::into_inner);
            Arc::clone(folders.entry(key).or_default())
        };
        cell.get_or_init(|| {
            let mut found = Vec::new();
            for entry in below(inventory, folder).map(Path::new) {
                match root.join(entry).symlink_metadata() {
                    Ok(meta) if meta.is_symlink() => found.push((entry.into(), Unusual::Link)),
                    Ok(meta) if meta.is_dir() => found.push((entry.into(), Unusual::Folder)),
                    Ok(_) => {}
                    Err(why) if is_absent(&why) => {}
                    Err(_) => {
                        return Err(refusal("a derived input folder could not be looked at"));
                    }
                }
            }
            Ok(Arc::new(found))
        })
        .clone()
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

    /// Registers cells for `inputs` under one lock, splitting the ones this snapshot claimed first
    /// from the ones already registered by another snapshot.
    pub(super) fn claim(&self, root: &Path, inputs: Vec<(PathBuf, InputKind)>) -> Claimed {
        let mut owned = Vec::new();
        let mut shared = Vec::new();
        {
            let mut stamps = self.stamps.lock().unwrap_or_else(PoisonError::into_inner);
            for (path, kind) in inputs {
                let key = (root.to_owned(), path.clone(), kind);
                match stamps.entry(key) {
                    Entry::Vacant(slot) => {
                        let cell = Arc::new(OnceLock::new());
                        slot.insert(Arc::clone(&cell));
                        owned.push((path, kind, cell));
                    }
                    Entry::Occupied(slot) => {
                        shared.push((path, kind, Arc::clone(slot.get())));
                    }
                }
            }
        }
        let turn = if shared.is_empty() {
            0
        } else {
            self.shared_turns.fetch_add(1, Ordering::Relaxed)
        };
        Claimed {
            owned,
            shared,
            turn,
        }
    }

    /// The one cell of `path` in this listing.
    pub(crate) fn cell(&self, root: &Path, path: PathBuf, kind: InputKind) -> StampCell {
        let mut stamps = self.stamps.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(stamps.entry((root.to_owned(), path, kind)).or_default())
    }

    /// Initializes `cell` once for this listing and returns a copy of its result.
    pub(super) fn fill_stamp(
        &self,
        cell: &StampCell,
        compute: impl FnOnce() -> Result<InputStamp, Unkeyable>,
    ) -> Result<InputStamp, Unkeyable> {
        cell.get_or_init(|| {
            #[cfg(test)]
            self.stamp_calls.fetch_add(1, Ordering::Relaxed);
            compute()
        })
        .clone()
    }

    fn record_mapped(&self, count: usize) {
        #[cfg(test)]
        self.mapped_paths.fetch_add(count, Ordering::Relaxed);
        #[cfg(not(test))]
        let _ = count;
    }

    #[cfg(test)]
    pub(crate) fn stamp_calls(&self) -> usize {
        self.stamp_calls.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn mapped_paths(&self) -> usize {
        self.mapped_paths.load(Ordering::Relaxed)
    }
}

fn same_list(git: &[String], listed: &BTreeSet<String>) -> bool {
    git.len() == listed.len() && git.iter().all(|path| listed.contains(path))
}
