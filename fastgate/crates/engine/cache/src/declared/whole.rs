//! The inputs of a target that declares none: every file of the checkout that Git tracks or would
//! add, and the ignored state that its runner can see. Only an `ignore` rule takes a file that Git
//! tracks out, and `[cache] exclude` any other one, because both say that no target reads it.

mod made;

use super::listing::Listing;
use super::{Derived, Request, Sees, covered_units, explicit, refusal};
use crate::Unkeyable;
use crate::files::ignored::{Entries, Ignored, Wanted, Where};
use crate::files::{Files, Kind};
use crate::globs::GlobScope;
use fastgate_workspace::select::{Pattern, RuleAction};
use made::Made;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant, UNIX_EPOCH};

type IgnoredCell = Arc<OnceLock<Result<Arc<Ignored>, Unkeyable>>>;

/// What the targets of one moment share, so that a hundred of them cost little more than one.
#[derive(Default)]
pub(super) struct Shared {
    kept: OnceLock<Arc<Kept>>,
    entries: OnceLock<Result<Entries, Unkeyable>>,
    ignored: Mutex<Vec<(Wanted, IgnoredCell)>>,
}

/// The listed files but those that are no input.
struct Kept {
    files: Arc<Files>,
    /// Relative to the checkout's top.
    without: BTreeSet<PathBuf>,
    digest: OnceLock<[u8; 32]>,
    revisions: OnceLock<[u8; 32]>,
}

impl Kept {
    fn new(files: &Arc<Files>, without: BTreeSet<PathBuf>) -> Arc<Self> {
        Arc::new(Self {
            files: Arc::clone(files),
            without,
            digest: OnceLock::new(),
            revisions: OnceLock::new(),
        })
    }

    fn holds(&self, path: &Path) -> bool {
        !self.without.contains(path)
    }

    fn digest(&self) -> [u8; 32] {
        let keep = |path: &Path| self.holds(path);
        *self.digest.get_or_init(|| self.files.digest(&keep))
    }

    fn revisions(&self) -> [u8; 32] {
        let keep = |path: &Path| self.holds(path);
        *self.revisions.get_or_init(|| self.files.revisions(&keep))
    }
}

/// The whole checkout as one target's key holds it.
pub struct Whole {
    kept: Arc<Kept>,
    made: Made,
    ignored: Arc<Ignored>,
    moved: Arc<Vec<PathBuf>>,
}

impl Whole {
    pub(super) fn of(
        request: &Request<'_>,
        (derived, sees): (&Derived<'_>, Sees),
        listing: &Listing<'_>,
        until: Instant,
    ) -> Result<Self, Unkeyable> {
        let kept = kept(request, listing)?;
        let mut refused = listing.files().refused();
        if let Some((_, why)) = refused.find(|(path, _)| kept.holds(path)) {
            return Err(Unkeyable(why.into()));
        }
        let folders = folders(listing, derived.folders)?;
        let wanted = wanted(request, listing, (folders, sees))?;
        Ok(Self {
            kept,
            made: Made::of(request, listing)?,
            ignored: ignored(listing, wanted, until)?,
            moved: Arc::clone(listing.moved()),
        })
    }

    /// The key's parts, by name.
    pub(crate) fn parts(&self) -> [(&'static str, [u8; 32]); 3] {
        [
            ("files", self.kept.digest()),
            ("installed packages", self.ignored.installed()),
            ("ignored files", self.ignored.files()),
        ]
    }

    /// The ignored folders that nobody watches for this target.
    pub fn unwatched(&self) -> &[PathBuf] {
        &self.ignored.unwatched
    }

    /// Whether the regular file at `path`, an absolute path without links, is part of the key.
    pub(super) fn holds(&self, path: &Path) -> bool {
        let files = &self.kept.files;
        path.strip_prefix(files.root()).is_ok_and(|path| {
            let file = files.file(path).filter(|file| file.kind == Kind::File);
            file.is_some() && self.kept.holds(path)
        })
    }

    /// Nothing that the key holds moved until the later look `after`, also no edit that was undone.
    pub(super) fn verify_unchanged(&self, after: &Self) -> Result<(), Unkeyable> {
        let counts = |path: &&PathBuf| {
            (self.kept.holds(path) || after.kept.holds(path)) && !self.rewritten(after, path)
        };
        if let Some(path) = after.moved.iter().find(counts) {
            let shown = path.display();
            return Err(refusal(&match self.kept.files.file(path) {
                Some(_) => format!("`{shown}` changed during the command"),
                None => format!(
                    "`{shown}` appeared during the command. If a run writes it, add it to \
                     `.gitignore`"
                ),
            }));
        }
        if let Some(path) = self.ignored.moved(&after.ignored).first() {
            return Err(refusal(&format!(
                "the ignored `{}` changed during the command. If no test reads it, add its name \
                 to `[cache] exclude`",
                path.display()
            )));
        }
        if self.parts() != after.parts() {
            return Err(refusal("the checkout changed during the command"));
        }
        Ok(())
    }

    /// A step before the target wrote the file again with the content that it had.
    fn rewritten(&self, after: &Self, path: &Path) -> bool {
        let file = |whole: &Self| whole.kept.files.file(path);
        self.made.holds(path) && file(self) == file(after)
    }

    /// Feeds what [`Whole::verify_unchanged`] compares into `hash`.
    pub(super) fn feed_state(&self, hash: &mut Sha256) {
        for (_, part) in self.parts() {
            hash.update(part);
        }
        hash.update(match self.made.nothing() {
            true => self.kept.revisions(),
            false => {
                let keep = |path: &Path| self.kept.holds(path) && !self.made.holds(path);
                self.kept.files.revisions(&keep)
            }
        });
    }

    /// Up to `limit` files of the key that changed at or after the time `since`.
    pub(super) fn changed_since(&self, since: (i64, i64), limit: usize) -> Vec<PathBuf> {
        let secs = since.0.try_into().unwrap_or_default();
        let nanos = since.1.try_into().unwrap_or_default();
        let when = UNIX_EPOCH + Duration::new(secs, nanos);
        let changed = self.kept.files.changed_since(when).into_iter();
        let changed = changed.filter(|path| self.kept.holds(path));
        changed.take(limit).collect()
    }
}

/// The checkout's files but those an `ignore` rule covers. A rule says that no check reads a file,
/// so the target's own `reads` bring one back.
fn kept(request: &Request<'_>, listing: &Listing<'_>) -> Result<Arc<Kept>, Unkeyable> {
    let files = listing.files();
    let all = listing
        .whole
        .kept
        .get_or_init(|| Kept::new(files, covered(listing)));
    if all.without.is_empty() {
        return Ok(Arc::clone(all));
    }
    let model = request.compiled.model();
    let units = covered_units(request.compiled, &request.targets);
    let reads = units.iter().flat_map(|unit| &model.targets[*unit].reads);
    let reads: Vec<Pattern> = reads.chain(request.around.reads).cloned().collect();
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

/// The files whose first rule is an `ignore` rule.
fn covered(listing: &Listing<'_>) -> BTreeSet<PathBuf> {
    let compiled = listing.place.compiled;
    let rules = &compiled.model().rules;
    let ignores = |rule: usize| matches!(rules[rule].action, RuleAction::Ignore);
    if !(0..rules.len()).any(ignores) {
        return BTreeSet::new();
    }
    let prefix = &listing.place.repo.prefix;
    let covered = listing.files().paths().filter(|path| {
        // A rule names paths below the project's own folder.
        let own = path.strip_prefix(prefix).ok();
        let own = own.and_then(fastgate_base::path::slashes);
        let hit = own.and_then(|own| compiled.rules().first(&own).map(|hit| hit.rule));
        hit.is_some_and(ignores)
    });
    covered.map(PathBuf::from).collect()
}

/// The folders that a language derived, relative to the checkout's top. One outside the checkout
/// is refused, because no file there is keyed.
fn folders(listing: &Listing<'_>, folders: &[PathBuf]) -> Result<Vec<PathBuf>, Unkeyable> {
    super::inside(listing.files().root(), folders)
}

fn wanted(
    request: &Request<'_>,
    listing: &Listing<'_>,
    (folders, sees): (Vec<PathBuf>, Sees),
) -> Result<Wanted, Unkeyable> {
    let target = |name: &&str| request.project.target.get(*name);
    let own = request.targets.iter().filter_map(target);
    let own = own.flat_map(|target| &target.value.include_ignored);
    let also = request.project.cache.include_ignored.iter().chain(own);
    let also = also.map(|glob| {
        let source = glob.source.location(&glob.key);
        Ok(Pattern {
            glob: glob.value.trim_end_matches('/').into(),
            source: source.ok_or_else(|| refusal("an `include-ignored` value has no place"))?,
        })
    });
    let every = matches!(sees, Sees::Everything);
    let seen = match sees {
        Sees::Everything => Where::All,
        Sees::Folders => Where::Within(folders),
    };
    Ok(Wanted {
        node: every,
        python: every,
        vendor: every,
        built: seen.clone(),
        loose: seen,
        project: PathBuf::from(&listing.place.repo.prefix),
        also: also.collect::<Result<_, Unkeyable>>()?,
        made: request.around.made.to_vec(),
    })
}

/// The ignored state as `wanted` asks for it, read once for every target that asks the same.
fn ignored(
    listing: &Listing<'_>,
    wanted: Wanted,
    until: Instant,
) -> Result<Arc<Ignored>, Unkeyable> {
    let Shared {
        entries, ignored, ..
    } = &listing.whole;
    let files = listing.files();
    let entries = entries.get_or_init(|| files.ignored_entries(until));
    let entries = entries.as_ref().map_err(Clone::clone)?;
    let cell = {
        let mut cells = ignored.lock().unwrap_or_else(PoisonError::into_inner);
        match cells.iter().find(|(known, _)| *known == wanted) {
            Some((_, cell)) => Arc::clone(cell),
            None => {
                let cell = IgnoredCell::default();
                cells.push((wanted.clone(), Arc::clone(&cell)));
                cell
            }
        }
    };
    let read = || files.ignored(entries, &wanted, until).map(Arc::new);
    cell.get_or_init(read).clone()
}
