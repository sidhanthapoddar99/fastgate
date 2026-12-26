//! What the snapshots of one moment share, across threads. Several targets checked together look at
//! the checkout's files once, ask Git for its ignored entries once and claim one cell per input
//! beside them. A snapshot that must prove nothing changed since an earlier one takes the
//! [`Listing::next`] of that moment: it looks at every file again.

mod git_state;
mod scoped;
pub(crate) use scoped::{Scopes, everywhere};

use super::Request;
use super::stamps::Stamps;
use super::whole::Shared;
use crate::Unkeyable;
use crate::files::Files;
use crate::files::ignored::{Began, Observation};
use crate::input::{InputKind, InputStamp};
use crate::outputs::Outputs;
use fastgate_base::path::AskedPaths;
use fastgate_workspace::git::Repo;
use fastgate_workspace::select::Compiled;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

/// A moment's look extended to a target's whole reach, made once.
type WideCell<'a> = Arc<OnceLock<Result<Arc<Listing<'a>>, Unkeyable>>>;

/// Where a listing looks, and what saves it work.
#[derive(Clone)]
pub struct Place<'a> {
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
    /// Git's answers, shared with wider looks at the same moment.
    refs: Arc<git_state::Refs>,
    /// What a command that may read anything could read beside the listed files.
    everything: OnceLock<Result<Vec<(String, String)>, Unkeyable>>,
    /// This moment's look extended to the whole reach of each target that may read any file there.
    wide: Mutex<BTreeMap<String, WideCell<'a>>>,
    /// The look of the moment before, whose extended looks this moment's extend from.
    earlier: Option<Arc<Files>>,
    pub(super) stamps: Arc<Stamps>,
    /// What Git ignored and what the ignored walks read from disk, shared by this moment's views:
    /// a look widened from this one keeps it, and a later look starts its own.
    pub(super) observed: Arc<Observation>,
    /// What the paths beside the checkout lead to, shared as `observed` is.
    paths: Arc<AskedPaths>,
    /// Resolved program inputs per `(cwd, search, name)`, shared by this moment's views.
    pub(super) resolved_programs: Arc<super::programs::Resolved>,
    /// What targets keyed by the whole checkout share.
    pub(super) whole: Shared,
}

impl<'a> Listing<'a> {
    /// Looks at the checkout now. `confirmed` says that a later look confirms every answer of
    /// this one, so this look may start from the listing that a reader before it made.
    pub fn look(place: Arc<Place<'a>>, until: Instant, confirmed: bool) -> Result<Self, Unkeyable> {
        let _list = fastgate_base::trace::span("cache_checkout_list");
        let (repo, folder, exclude) = (&place.repo, &place.folder, &place.exclude);
        let began = Began::now(repo, confirmed);
        let files = Files::look_with(repo, folder, exclude, until, None, confirmed)?;
        let observed = Observation::of_look(repo, began);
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
        let began = Began::now(&place.repo, false);
        let (now, moved) = match files.later(until)? {
            None => (Arc::clone(files), Vec::new()),
            Some((later, moved)) => (Arc::new(later), moved),
        };
        let observed = Observation::of_look(&place.repo, began);
        Ok(Self {
            earlier: Some(Arc::clone(files)),
            ..Self::of(place, now, moved, observed)
        })
    }

    /// The moment after this one.
    pub fn next(self, until: Instant) -> Result<Self, Unkeyable> {
        Self::after(self.place, &self.files, until)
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
            refs: Arc::default(),
            everything: OnceLock::new(),
            wide: Mutex::default(),
            earlier: None,
            stamps: Arc::default(),
            observed,
            paths: Arc::default(),
            resolved_programs: Arc::default(),
            whole: Shared::default(),
        }
    }

    /// The time right before the look at what this moment holds, on the clock that a change time is
    /// told by.
    pub fn began(&self) -> (i64, i64) {
        self.observed.began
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
    /// `request` describes: what its tools and its build write, and what every target leaves out.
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
    pub fn stamps(&self) -> &Arc<Stamps> {
        &self.stamps
    }

    /// What this moment knows of the paths that lead to a program.
    pub fn paths(&self) -> &AskedPaths {
        &self.paths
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
}
