//! What the snapshots of one moment share, across threads. Several targets checked together look at
//! the checkout's files once, ask Git for its ignored entries once, map the files through the
//! selection model once and claim one cell per input beside them. A snapshot that must prove
//! nothing changed since an earlier one takes the [`Listing::next`] of that moment: it looks at
//! every file again and keeps only the earlier selection mapping, when no file came or went.

mod git_state;
mod scoped;
pub(crate) use scoped::{Scopes, everywhere};

use super::excludes::{Entries, GitIgnored};
use super::stamps::Stamps;
use super::whole::Shared;
use super::{Request, refusal};
use crate::Unkeyable;
use crate::files::Files;
use crate::files::ignored::Observation;
use crate::input::{InputKind, InputStamp};
use crate::inventory::{Reached, map_paths, reached_by, text, unit_paths};
use crate::outputs::Outputs;
use fastgate_base::fs::file::is_absent;
use fastgate_workspace::git::Repo;
use fastgate_workspace::select::Compiled;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Instant;

/// An entry of the checkout's list that is no plain file.
#[derive(Clone, Copy)]
pub(super) enum Unusual {
    Link,
    /// A submodule or a nested repository, none of whose files the checkout lists.
    Folder,
}

type Unusuals = Arc<Vec<(PathBuf, Unusual)>>;
type UnusualCell = Arc<OnceLock<Result<Unusuals, Unkeyable>>>;
/// The listed files, those of them Git does not track, and what they reach through the model.
type Mapped = Arc<(BTreeSet<String>, BTreeSet<String>, Reached)>;
/// A moment's look extended to a target's whole reach, made once.
type WideCell<'a> = Arc<OnceLock<Result<Arc<Listing<'a>>, Unkeyable>>>;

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

/// Where a listing looks, and what saves it work.
#[derive(Clone)]
pub struct Place<'a> {
    /// The selection model whose mapping of the files the listing keeps.
    pub compiled: &'a Compiled,
    pub repo: Repo,
    /// The folder that holds the index of each checkout.
    pub folder: PathBuf,
    /// The names that `.fastignore` takes out.
    pub exclude: fastgate_workspace::config::FastIgnore,
    /// Stamps from an earlier run, for files that the index does not hold.
    pub hints: Hints,
}

/// Stamps that save reading a file again while its revision is the same.
pub type Hints = BTreeMap<HintKey, InputStamp>;
pub(crate) type HintKey = (PathBuf, InputKind);

/// The listing of one checkout at one moment, filled as concurrent snapshots ask for each part.
pub struct Listing<'a> {
    pub(super) place: Arc<Place<'a>>,
    files: Arc<Files>,
    /// What moved since the moment before this one, relative to the checkout's top.
    moved: Arc<Vec<PathBuf>>,
    /// The project's folder, resolved.
    root: PathBuf,
    inventory: OnceLock<Vec<String>>,
    /// A mapping kept from an earlier listing of the same model, reused only when the fresh file
    /// list equals its listed set.
    prior_reached: Option<Mapped>,
    /// The listed files and what they reach through the model.
    reached: OnceLock<Result<Mapped, Unkeyable>>,
    ignored: OnceLock<Result<Entries, Unkeyable>>,
    /// The commit of HEAD and the tags.
    refs: OnceLock<Result<(String, Vec<u8>), Unkeyable>>,
    /// What a command that may read anything could read beside the listed files.
    everything: OnceLock<Result<Vec<(String, String)>, Unkeyable>>,
    /// The links and nested repositories in each folder that targets derived.
    unusual: Mutex<BTreeMap<PathBuf, UnusualCell>>,
    /// This moment's look extended to the whole reach of each target that may read any file there.
    wide: Mutex<BTreeMap<String, WideCell<'a>>>,
    /// The look of the moment before, whose extended looks this moment's extend from.
    earlier: Option<Arc<Files>>,
    pub(super) stamps: Stamps,
    /// What Git ignored and what the ignored walks read from disk, shared by this moment's views:
    /// a look widened from this one keeps it, and a later look starts its own.
    pub(super) observed: Arc<Observation>,
    /// What targets keyed by the whole checkout share.
    pub(super) whole: Shared,
    #[cfg(test)]
    mapped_paths: AtomicUsize,
}

impl<'a> Listing<'a> {
    /// Looks at the checkout now. `confirmed` says that a later look confirms every answer of
    /// this one, so this look may start from the listing that a reader before it made.
    pub fn look(place: Arc<Place<'a>>, until: Instant, confirmed: bool) -> Result<Self, Unkeyable> {
        let _list = fastgate_base::trace::span("cache_checkout_list");
        let (repo, folder, exclude) = (&place.repo, &place.folder, &place.exclude);
        let files = Files::look_with(repo, folder, exclude, until, None, confirmed)?;
        let observed = Observation::of_look(repo, confirmed);
        Ok(Self::of(place, Arc::new(files), Vec::new(), observed))
    }

    /// Looks again at the checkout of an earlier look, and names what moved since that look began.
    /// When something moved, the look that found it is this moment's look.
    pub fn after(
        place: Arc<Place<'a>>,
        files: &Arc<Files>,
        until: Instant,
    ) -> Result<Self, Unkeyable> {
        let _list = fastgate_base::trace::span("cache_checkout_list");
        let (now, moved) = match files.later(until)? {
            None => (Arc::clone(files), Vec::new()),
            Some((later, moved)) => (Arc::new(later), moved),
        };
        let observed = Observation::of_look(&place.repo, false);
        Ok(Self {
            earlier: Some(Arc::clone(files)),
            ..Self::of(place, now, moved, observed)
        })
    }

    /// The moment after this one.
    pub fn next(self, until: Instant) -> Result<Self, Unkeyable> {
        let prior_reached = self.reached.into_inner().and_then(Result::ok);
        Ok(Self {
            prior_reached,
            ..Self::after(self.place, &self.files, until)?
        })
    }

    fn of(
        place: Arc<Place<'a>>,
        files: Arc<Files>,
        moved: Vec<PathBuf>,
        observed: Arc<Observation>,
    ) -> Self {
        Self {
            root: files.root().join(&place.repo.prefix),
            place,
            files,
            moved: Arc::new(moved),
            inventory: OnceLock::new(),
            prior_reached: None,
            reached: OnceLock::new(),
            ignored: OnceLock::new(),
            refs: OnceLock::new(),
            everything: OnceLock::new(),
            unusual: Mutex::default(),
            wide: Mutex::default(),
            earlier: None,
            stamps: Stamps::default(),
            observed,
            whole: Shared::default(),
            #[cfg(test)]
            mapped_paths: AtomicUsize::new(0),
        }
    }

    /// The look at the checkout's files that this moment began with.
    pub fn files(&self) -> &Arc<Files> {
        &self.files
    }

    /// What Git ignores at this listing's moment, queried once per listing.
    pub fn ignored_entries(
        &self,
        until: Instant,
    ) -> Result<Arc<crate::files::ignored::Entries>, Unkeyable> {
        super::whole::entries(self, until)
    }

    /// The one answer to which paths of this look's checkout are outputs of the target that
    /// `request` describes: what its tools and its steps write, and what every target leaves out.
    pub fn outputs(&self, request: &Request<'_>) -> Result<Outputs, Unkeyable> {
        let project = Path::new(&self.place.repo.prefix);
        let around = &request.around;
        let exclude = &self.place.exclude;
        Outputs::new(
            self.files.root(),
            project,
            around.outputs,
            exclude,
            around.made,
        )
    }

    /// The stamps of inputs beside the checkout's files, which each snapshot of the moment shares.
    pub fn stamps(&self) -> &Stamps {
        &self.stamps
    }

    pub(super) fn moved(&self) -> &Arc<Vec<PathBuf>> {
        &self.moved
    }

    /// The project's folder, resolved.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The project's files that Git tracks or would add, relative to its folder and sorted. A
    /// repository inside it is one entry, and none of its files is listed.
    pub fn inventory(&self) -> &[String] {
        self.inventory.get_or_init(|| {
            let nested = self.files.nested();
            let in_nested = |path: &Path| {
                let mut above = path.ancestors().filter_map(Path::to_str);
                !nested.is_empty() && above.any(|folder| nested.contains(folder))
            };
            let listed = self.files.paths().filter(|path| !in_nested(path));
            let listed = listed.chain(nested.iter().map(Path::new));
            let own = listed.filter_map(|path| path.strip_prefix(&self.place.repo.prefix).ok());
            // Every path of the list came from text.
            let mut own: Vec<String> = own
                .filter_map(fastgate_base::path::slashes)
                .filter(|path| !path.is_empty())
                .collect();
            own.sort_unstable();
            own
        })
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
        if std::ptr::eq(self.place.compiled, compiled) {
            let kept = self.reached.get_or_init(|| {
                let untracked = self.untracked();
                if let Some(prior) = &self.prior_reached
                    && same_list(git, &prior.0)
                    && prior.1 == untracked
                {
                    return Ok(Arc::clone(prior));
                }
                let listed: BTreeSet<String> = git.iter().cloned().collect();
                self.record_mapped(listed.len());
                let reached = reached_by(compiled, listed.clone(), untracked.clone());
                reached.map(|reached| Arc::new((listed, untracked, reached)))
            });
            if let Ok(mapped) = kept
                && same_list(git, &mapped.0)
            {
                let (listed, _, reached) = mapped.as_ref();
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
                    // Git lists none of these, so it tracks none of them.
                    let reached = reached_by(compiled, unlisted.clone(), unlisted)?;
                    found.extend(unit_paths(&reached, units));
                }
                return Ok(found);
            }
        }
        self.record_mapped(git.len() + observed.len());
        let untracked = self.untracked();
        map_paths(
            compiled,
            units,
            observed.into_iter(),
            git.to_vec(),
            untracked,
        )
    }

    /// The project's files Git would add, relative to its folder: those of
    /// [`Listing::inventory`] that Git does not track.
    fn untracked(&self) -> BTreeSet<String> {
        let prefix = Path::new(&self.place.repo.prefix);
        let own = self.files.untracked().iter();
        let own = own.filter_map(|name| Path::new(name).strip_prefix(prefix).ok());
        own.filter_map(fastgate_base::path::slashes).collect()
    }

    /// The links and nested repositories that the project's list holds below `folder`. Each folder
    /// is looked at once, however many targets derive it.
    pub(super) fn unusual(&self, folder: &Path) -> Result<Unusuals, Unkeyable> {
        let cell = {
            let mut folders = self.unusual.lock().unwrap_or_else(PoisonError::into_inner);
            Arc::clone(folders.entry(folder.to_owned()).or_default())
        };
        cell.get_or_init(|| {
            let mut found = Vec::new();
            for entry in below(self.inventory(), folder).map(Path::new) {
                match self.root.join(entry).symlink_metadata() {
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

    /// The ignored entries Git lists for the project, listed once.
    pub(super) fn ignored(&self) -> Result<Entries, Unkeyable> {
        let entries = self.ignored.get_or_init(|| {
            let _list = fastgate_base::trace::span("cache_checkout_list");
            GitIgnored::entries(&self.place.repo)
        });
        entries.clone()
    }

    fn record_mapped(&self, count: usize) {
        #[cfg(test)]
        self.mapped_paths.fetch_add(count, Ordering::Relaxed);
        #[cfg(not(test))]
        let _ = count;
    }

    #[cfg(test)]
    pub(crate) fn mapped_paths(&self) -> usize {
        self.mapped_paths.load(Ordering::Relaxed)
    }
}

fn same_list(git: &[String], listed: &BTreeSet<String>) -> bool {
    git.len() == listed.len() && git.iter().all(|path| listed.contains(path))
}
