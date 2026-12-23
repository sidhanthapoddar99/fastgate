//! The files of the checkout that count: those that Git lists, but for what an `ignore` rule takes
//! out.

use crate::Unkeyable;
use crate::declared::listing::Listing;
use crate::declared::{Request, config_reads, config_rewrites, explicit, suite_reads};
use crate::files::Files;
use crate::globs::GlobScope;
use fastgate_workspace::select::{Pattern, RuleAction};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

/// The listed files but those that are no input.
pub(super) struct Kept {
    pub(super) files: Arc<Files>,
    /// Relative to the checkout's top.
    without: BTreeSet<PathBuf>,
    digest: OnceLock<[u8; 32]>,
    revisions: OnceLock<[u8; 32]>,
}

impl Kept {
    pub(super) fn new(files: &Arc<Files>, without: BTreeSet<PathBuf>) -> Arc<Self> {
        Arc::new(Self {
            files: Arc::clone(files),
            without,
            digest: OnceLock::new(),
            revisions: OnceLock::new(),
        })
    }

    pub(super) fn holds(&self, path: &Path) -> bool {
        !self.without.contains(path)
    }

    pub(in crate::declared) fn without(&self) -> &BTreeSet<PathBuf> {
        &self.without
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

/// The checkout's files but those an `ignore` rule covers. A rule says that no check reads a file,
/// so the target's own `reads` bring one back.
pub(super) fn kept(request: &Request<'_>, listing: &Listing<'_>) -> Result<Arc<Kept>, Unkeyable> {
    let files = listing.files();
    if request.around.opens.is_some() {
        return Ok(Kept::new(files, BTreeSet::new()));
    }
    let all = listing
        .whole
        .kept
        .get_or_init(|| Kept::new(files, covered(listing)));
    if all.without.is_empty() {
        return Ok(Arc::clone(all));
    }
    let mut reads = named(request);
    reads.extend(rewrites(request));
    let reads = GlobScope::new(&explicit::with_folders(listing.root(), &reads))?;
    let prefix = &listing.place.repo.prefix;
    let read = |path: &PathBuf| {
        let own = path.strip_prefix(prefix);
        own.is_ok_and(|path| reads.includes(path))
    };
    if !all.without.iter().any(read) {
        return Ok(Arc::clone(all));
    }
    let without = all.without.iter().filter(|path| !read(path));
    Ok(Kept::new(files, without.cloned().collect()))
}

/// What the target says it reads, with what its runner and its steps say.
pub(super) fn reads(request: &Request<'_>) -> Vec<Pattern> {
    let mut paths = required(request);
    paths.extend(rewrites(request));
    paths
}

/// What [`required`] says, with what a `parts` target of the target's reads.
pub(super) fn named(request: &Request<'_>) -> Vec<Pattern> {
    let mut reads = required(request);
    if request.around.opens.is_none() {
        reads.extend(suite_reads(request.compiled, &request.targets));
    }
    reads
}

/// A rewrite may be absent before the run creates it. Only reads must resolve.
pub(super) fn required(request: &Request<'_>) -> Vec<Pattern> {
    let mut reads = config_reads(request.compiled, &request.targets, request.around.opens);
    reads.extend(request.around.reads.iter().cloned());
    reads
}

/// The files the target says it alone writes again during its run.
pub(super) fn rewrites(request: &Request<'_>) -> Vec<Pattern> {
    config_rewrites(request.compiled, &request.targets)
}

/// The files whose first rule is an `ignore` rule.
fn covered(listing: &Listing<'_>) -> BTreeSet<PathBuf> {
    let compiled = listing.place.compiled;
    let rules = &compiled.model().rules;
    let ignores = |rule: usize| matches!(rules[rule].action, RuleAction::Ignore);
    if listing.place.exclude.is_empty() && !(0..rules.len()).any(ignores) {
        return BTreeSet::new();
    }
    let prefix = &listing.place.repo.prefix;
    let covered = listing.files().paths().filter(|path| {
        if listing.place.exclude.skips(path, false) {
            return true;
        }
        // A rule names paths below the project's own folder.
        let own = path.strip_prefix(prefix).ok();
        let own = own.and_then(fastgate_base::path::slashes);
        let hit = own.and_then(|own| compiled.rules().first(&own).map(|hit| hit.rule));
        hit.is_some_and(ignores)
    });
    covered.map(PathBuf::from).collect()
}
