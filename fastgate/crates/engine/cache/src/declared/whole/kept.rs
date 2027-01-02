//! The files of the checkout that count: those that Git lists, but for what the config says that
//! nobody reads. And what the target names, for each part of the look that asks.

use crate::Unkeyable;
use crate::declared::listing::{Listing, everywhere};
use crate::declared::{Derived, Opens, Owned, Request, Scopes, config_named, explicit};
use crate::files::{Files, Kind};
use fastgate_workspace::config::FastIgnore;
use fastgate_workspace::select::{Pattern, Suite};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

/// The listed files but those that are no input.
pub(super) struct Kept {
    pub(super) files: Arc<Files>,
    /// Relative to the checkout's top.
    without: BTreeSet<PathBuf>,
    everywhere: OnceLock<BTreeSet<usize>>,
    digest: OnceLock<[u8; 32]>,
    revisions: OnceLock<[u8; 32]>,
}

impl Kept {
    pub(super) fn new(files: &Arc<Files>, without: BTreeSet<PathBuf>) -> Arc<Self> {
        Arc::new(Self {
            files: Arc::clone(files),
            without,
            everywhere: OnceLock::new(),
            digest: OnceLock::new(),
            revisions: OnceLock::new(),
        })
    }

    pub(super) fn holds(&self, path: &Path) -> bool {
        !self.without.contains(path)
    }

    /// Refuses the key when nothing stands for a path that counts and that `needed` accepts, such as
    /// a link to a folder outside the checkout.
    pub(super) fn refuse(&self, needed: &dyn Fn(&Path) -> bool) -> Result<(), Unkeyable> {
        let mut refused = self.files.refused();
        let refused = refused.find(|(path, _)| self.holds(path) && needed(path));
        refused.map_or(Ok(()), |(_, why)| Err(Unkeyable::new(why.into())))
    }

    pub(in crate::declared) fn without(&self) -> &BTreeSet<PathBuf> {
        &self.without
    }

    /// The files that the key of every target counts, by their places in the list. The targets of
    /// a look share the answer.
    pub(super) fn everywhere(&self) -> &BTreeSet<usize> {
        let counts = |path: &Path| everywhere(self.files.prefix(), path) && self.holds(path);
        self.everywhere.get_or_init(|| {
            let files = self.files.listed_kinds().enumerate();
            let every = files.filter(|(_, (name, _))| counts(Path::new(name)));
            every.map(|(at, _)| at).collect()
        })
    }

    /// A complete set of listed operands needs no ignored inventory. Configs and
    /// tools have their own stamps. Keep the wider key for additional input rules
    /// or an unlisted operand. A link can lead the tool to config files beside
    /// its destination, outside the search from the supplied path.
    pub(super) fn operands_only(&self, request: &Request<'_>, derived: &Derived<'_>) -> bool {
        let Some(tool) = request.around.opens.filter(|tool| tool.only_operands) else {
            return false;
        };
        derived.folders.is_empty()
            && request.around.made.is_empty()
            && request.around.scripts.is_empty()
            && reads(request).is_empty()
            && rewrites(request).is_empty()
            && tool.within.as_ref().is_some_and(|files| {
                files
                    .iter()
                    .all(|path| self.files.file(path).is_some_and(|f| f.kind == Kind::File))
            })
    }

    pub(super) fn tool_digest(&self, opens: &Opens, only_operands: bool) -> [u8; 32] {
        if only_operands {
            self.files.digest(&|path| opens.holds(path))
        } else {
            self.files.digest_opening(&|_| true, Some(opens))
        }
    }

    pub(super) fn digest(&self) -> [u8; 32] {
        let keep = |path: &Path| self.holds(path);
        *self.digest.get_or_init(|| self.files.digest(&keep))
    }

    pub(super) fn revisions(&self) -> [u8; 32] {
        let keep = |path: &Path| self.holds(path);
        *self.revisions.get_or_init(|| self.files.revisions(&keep))
    }
}

/// The checkout's files but those that nobody reads. The target brings one back by its name.
pub(super) fn kept(
    request: &Request<'_>,
    listing: &Listing<'_>,
    until: Instant,
) -> Result<Arc<Kept>, Unkeyable> {
    let files = listing.files();
    if request.around.opens.is_some() {
        return Ok(Kept::new(files, BTreeSet::new()));
    }
    let all = listing.whole.kept.get_or_init(|| {
        let covered = covered(listing, until)?;
        Ok(Kept::new(files, covered))
    });
    let all = all.as_ref().map_err(Clone::clone)?;
    if all.without.is_empty() {
        return Ok(Arc::clone(all));
    }
    let scopes = scopes(
        request,
        listing.root(),
        Path::new(&listing.place.repo.prefix),
    )?;
    if !all.without.iter().any(|path| scopes.names(path)) {
        return Ok(Arc::clone(all));
    }
    let without = all.without.iter().filter(|path| !scopes.names(path));
    Ok(Kept::new(files, without.cloned().collect()))
}

/// The scopes of the request's targets in the project at `root`, with what its runner
/// reads.
pub(super) fn scopes(
    request: &Request<'_>,
    root: &Path,
    prefix: &Path,
) -> Result<Scopes, Unkeyable> {
    let config = (request.project, request.compiled);
    let owned = Owned::new(config, prefix, &request.targets)?;
    let mut reads = config_named(request.compiled, &request.targets);
    reads.extend(request.around.reads.iter().cloned());
    let targets = (request.targets.iter().copied(), request.around.reach_all);
    let reads = explicit::with_folders(root, &reads);
    Scopes::new(targets, request.project, &reads, owned)
}

/// What the target and its runner read, and what a `parts` target of the target's reads
/// and none of its parts names. A listed file among the last counts by [`Owned`], which knows
/// whether a part holds it. A check tool opens only what its unit reads.
pub(super) fn reads(request: &Request<'_>) -> Vec<Pattern> {
    let any = request.around.opens.is_none();
    let leads = request.compiled.leads();
    let led = request.targets.iter().filter_map(|name| leads.to(name));
    let own = led.flat_map(|led| led.reads.iter().chain(led.beside.iter().filter(|_| any)));
    let suites = suites(request).filter(|_| any);
    let all = own.chain(request.around.reads);
    all.chain(suites.flat_map(|suite| &suite.reads))
        .cloned()
        .collect()
}

/// The files the target says it alone writes again during its run. One may be absent before the
/// run creates it, and a read must resolve.
pub(super) fn rewrites(request: &Request<'_>) -> Vec<Pattern> {
    let leads = request.compiled.leads();
    let led = request.targets.iter().filter_map(|name| leads.to(name));
    let own = led.flat_map(|led| &led.rewrites);
    own.chain(suites(request).flat_map(|suite| &suite.rewrites))
        .cloned()
        .collect()
}

/// The `parts` targets that run one of the request's targets.
fn suites<'a>(request: &Request<'a>) -> impl Iterator<Item = &'a Suite> {
    let leads = request.compiled.leads().suites().iter();
    leads.filter(|suite| request.targets.iter().any(|name| suite.runs(name)))
}

/// The files that nobody reads.
fn covered(listing: &Listing<'_>, until: Instant) -> Result<BTreeSet<PathBuf>, Unkeyable> {
    let place = &listing.place;
    if place.exclude.is_empty() {
        return Ok(BTreeSet::new());
    }
    let covered = |path: &Path, rules: &[usize]| unread(&place.exclude, path, rules);
    listing.files().decided(place.compiled, covered, until)
}

/// Whether the config says that no check reads the listed file at `path`, relative to the checkout's
/// top, as the selection decides it: none of the `rules` counts it, and `.fastignore` leaves it out.
pub(in crate::declared) fn unread(exclude: &FastIgnore, path: &Path, rules: &[usize]) -> bool {
    rules.is_empty() && exclude.skips(path, false)
}
