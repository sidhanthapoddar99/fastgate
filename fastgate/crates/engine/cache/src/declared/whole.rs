//! The inputs of a target that declares none: every file of the checkout that Git tracks or would
//! add, and the ignored state that its runner can see. Only an `ignore` rule takes a file that Git
//! tracks out, and `[cache] exclude` any other one, because both say that no target reads it.

mod kept;
mod made;

use super::listing::Listing;
use super::{Derived, Opens, Request, Sees, refusal};
use crate::Unkeyable;
use crate::files::ignored::{Entries, Ignored, Wanted, Where};
use crate::files::{HEAD_LOG, Kind};
use fastgate_workspace::select::Pattern;
use kept::{Kept, kept, reads};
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
    /// The folders that listed links lead to.
    linked: OnceLock<Vec<PathBuf>>,
    ignored: Mutex<Vec<(Wanted, IgnoredCell)>>,
}

/// The whole checkout as one target's key holds it.
pub struct Whole {
    kept: Arc<Kept>,
    made: Made,
    ignored: Arc<Ignored>,
    moved: Arc<Vec<PathBuf>>,
    /// What the tool opens, and the digest of the checkout as it sees it.
    opens: Option<(Opens, [u8; 32])>,
}

impl Whole {
    /// `opened`, when given, names the only files that count by content, for a target that no
    /// check tool's own list describes. Where a link to a folder lies among the ignored files the
    /// target sees, it leads to files that `opened` may count by name alone, so every file counts.
    /// Without `opened`, the ignored files that count are those of the folders a key with no table
    /// watches, which can be wider than the narrowed ones.
    pub(super) fn of(
        request: &Request<'_>,
        (derived, sees): (&Derived<'_>, Sees),
        listing: &Listing<'_>,
        until: Instant,
        opened: Option<Opens>,
    ) -> Result<Self, Unkeyable> {
        let kept = kept(request, listing)?;
        let mut refused = listing.files().refused();
        if let Some((_, why)) = refused.find(|(path, _)| kept.holds(path)) {
            return Err(Unkeyable(why.into()));
        }
        let walk = |folders: &[PathBuf]| {
            // A folder outside the checkout is refused, because no file there is keyed.
            let folders = super::inside(listing.files().root(), folders)?;
            let wanted = wanted(request, listing, (folders, sees), until)?;
            ignored(listing, wanted, until)
        };
        let wide = derived.wide.unwrap_or(derived.folders);
        let (ignored, opened) = match opened {
            Some(opened) => {
                let narrow = walk(derived.folders)?;
                // The suite scan sees only files Git lists. An ignored test or setup file
                // may import any listed file, even one no listed test imports.
                let unscanned = matches!(sees, Sees::Everything)
                    && narrow
                        .paths()
                        .any(fastgate_workspace::imports::suite::unscanned);
                match !unscanned && narrow.folder_links.is_empty() {
                    true => (narrow, Some(opened)),
                    false => (walk(wide)?, None),
                }
            }
            None => (walk(wide)?, None),
        };
        let opens = request.around.opens.cloned().or(opened).map(|opens| {
            let digest = kept.files.digest_opening(&|_| true, Some(&opens));
            (opens, digest)
        });
        Ok(Self {
            opens,
            kept,
            made: Made::of(request, listing)?,
            ignored,
            moved: Arc::clone(listing.moved()),
        })
    }

    /// The key's parts, by name.
    pub(crate) fn parts(&self) -> [(&'static str, [u8; 32]); 3] {
        [
            ("files", self.files()),
            ("installed packages", self.ignored.installed()),
            ("ignored files", self.ignored.files()),
        ]
    }

    fn files(&self) -> [u8; 32] {
        let opened = self.opens.as_ref().map(|(_, digest)| *digest);
        opened.unwrap_or_else(|| self.kept.digest())
    }

    /// Whether the content of the listed file at `path` counts, and not its name alone.
    fn opens(&self, path: &Path) -> bool {
        let opens = self.opens.as_ref();
        self.kept.holds(path) && opens.is_none_or(|(opens, _)| opens.holds(path))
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
            file.is_some() && self.opens(path)
        })
    }

    /// Whether the key answers for the content of `path`, a file or a link of the checkout that a
    /// tool says it read: one that counts itself, or one in a folder that counts by what was installed there.
    pub fn answers_for(&self, path: &Path) -> bool {
        let files = &self.kept.files;
        let link = |path: &Path| files.file(path).is_some_and(|file| file.kind == Kind::Link);
        self.holds(path)
            || path
                .strip_prefix(files.root())
                .is_ok_and(|path| link(path) || self.ignored.answers_for(path))
    }

    /// Nothing that the key holds moved until the later look `after`, also no edit that was undone.
    /// A step before the target, or the target itself for what [`Whole::written`] gave `own` after
    /// the run before, may write a file again with the content that it had.
    pub(super) fn verify_unchanged(
        &self,
        after: &Self,
        own: &BTreeSet<PathBuf>,
    ) -> Result<(), Unkeyable> {
        let again = self.rewritten(after);
        let counts = |path: &&PathBuf| {
            !again.contains(*path) || !self.made.holds(path) && !own.contains(*path)
        };
        let head = Path::new(HEAD_LOG);
        if let Some(path) = self.moved(after).find(counts) {
            let shown = path.display();
            return Err(refusal(&match self.kept.files.file(path) {
                Some(_) if again.contains(path) => put_back(path),
                Some(_) => format!("`{shown}` changed during the command"),
                None => format!(
                    "`{shown}` appeared during the command. If a run writes it, add it to \
                     `.gitignore`"
                ),
            }));
        }
        if let Some((path, name)) = self.ignored_moved(after, |_| true) {
            return Err(refusal(&format!(
                "the ignored `{}` changed during the command. If no test reads it, add `{name}` to \
                 `[cache] exclude`",
                path.display()
            )));
        }
        let mut written = self.ignored.moved(&after.ignored).into_iter();
        if let Some(path) = written.find(|path| !own.contains(&after.ignored.place(path))) {
            return Err(refusal(&put_back(&path)));
        }
        if after.moved.iter().any(|path| path == head) {
            return Err(refusal(
                "Git's HEAD moved during the command, so files may have come and gone",
            ));
        }
        if self.parts() != after.parts() {
            return Err(refusal("the checkout changed during the command"));
        }
        Ok(())
    }

    /// The files whose content counts and that moved until the later look `after`.
    fn moved<'a>(&'a self, after: &'a Self) -> impl Iterator<Item = &'a PathBuf> {
        let held = |path: &&PathBuf| self.opens(path) || after.opens(path);
        let moved = after.moved.iter();
        moved
            .filter(|path| *path != Path::new(HEAD_LOG))
            .filter(held)
    }

    /// What something wrote until the later look `after`: the files of the key that it wrote again
    /// with the content that they had, and each ignored folder or file that moved.
    pub(super) fn written(&self, after: &Self) -> BTreeSet<PathBuf> {
        let ignored = self.ignored.moved(&after.ignored).into_iter();
        let mut written = self.rewritten(after);
        written.extend(ignored.map(|path| after.ignored.place(&path)));
        written
    }

    /// The files of the key that something wrote again with the content that they had.
    fn rewritten(&self, after: &Self) -> BTreeSet<PathBuf> {
        let same = |path: &&PathBuf| self.kept.files.file(path) == after.kept.files.file(path);
        self.moved(after).filter(same).cloned().collect()
    }

    /// Feeds what [`Whole::verify_unchanged`] compares into `hash`.
    pub(super) fn feed_state(&self, hash: &mut Sha256) {
        for (_, part) in self.parts() {
            hash.update(part);
        }
        hash.update(self.ignored.revisions());
        hash.update(match self.made.nothing() && self.opens.is_none() {
            true => self.kept.revisions(),
            false => {
                let keep = |path: &Path| self.opens(path) && !self.made.holds(path);
                self.kept.files.revisions(&keep)
            }
        });
    }

    /// The first path that Git ignores and that the later look `after` finds with another content,
    /// with the name that `[cache] exclude` takes to leave it out. `among` is asked about its
    /// ignored folder.
    pub fn ignored_moved(
        &self,
        after: &Self,
        among: impl Fn(&Path) -> bool,
    ) -> Option<(PathBuf, String)> {
        let mut moved = self.ignored.moved(&after.ignored).into_iter();
        let path = moved.find(|path| {
            !self.ignored.same(&after.ignored, path) && among(&after.ignored.place(path))
        })?;
        let name = after.ignored.line(&path);
        Some((path, name))
    }

    /// A path that Git ignores and that changed at or after the time `since`, with the name that
    /// `[cache] exclude` takes to leave it out. The folder stands for a file that is gone.
    pub fn ignored_since(&self, since: (i64, i64)) -> Option<(PathBuf, String)> {
        let path = self.ignored.changed_since(self.kept.files.root(), since)?;
        let line = self.ignored.line(&path);
        Some((path, line))
    }

    /// Up to `limit` files of the key that changed at or after the time `since`.
    pub(super) fn changed_since(&self, since: (i64, i64), limit: usize) -> Vec<PathBuf> {
        let secs = since.0.try_into().unwrap_or_default();
        let nanos = since.1.try_into().unwrap_or_default();
        let when = UNIX_EPOCH + Duration::new(secs, nanos);
        let changed = self.kept.files.changed_since(when).into_iter();
        let changed = changed.filter(|path| self.opens(path));
        changed.take(limit).collect()
    }
}

fn put_back(path: &Path) -> String {
    format!(
        "`{}` was written during the command and holds what it held before. If the next run writes \
         it too, its pass is stored",
        path.display()
    )
}

fn wanted(
    request: &Request<'_>,
    listing: &Listing<'_>,
    (folders, sees): (Vec<PathBuf>, Sees),
    until: Instant,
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
    // Cargo's programs and vendored packages are nothing that a check tool opens. A target keyed
    // by what it reads sees them as a target keyed by the whole checkout does.
    let tool = request.around.opens;
    let every = matches!(sees, Sees::Everything) && tool.is_none();
    // A link that Git tracks leads its readers to the folder behind it, ignored or not.
    let linked = listing
        .whole
        .linked
        .get_or_init(|| listing.files().linked_folders());
    let entries = entries(listing, until)?;
    let (whole, beside) = linked
        .iter()
        .cloned()
        .partition(|folder| entries.hide(folder));
    Ok(Wanted {
        node: every || tool.is_some_and(|tool| tool.node),
        python: every || tool.is_some_and(|tool| tool.python),
        vendor: every,
        programs: every,
        seen: match sees {
            Sees::Everything => Where::All,
            Sees::Folders => Where::Within([folders, beside].concat()),
        },
        project: PathBuf::from(&listing.place.repo.prefix),
        also: also.collect::<Result<_, Unkeyable>>()?,
        reads: reads(request),
        whole,
        made: request.around.made.to_vec(),
        // Only a check tool's own list narrows what ignored files count. A target narrowed by
        // the reads table keys them as `Whole` does, because the table cannot list them all.
        opens: tool.cloned(),
    })
}

/// What Git ignores, asked once for all targets of the moment.
fn entries<'l>(listing: &'l Listing<'_>, until: Instant) -> Result<&'l Entries, Unkeyable> {
    let entries = &listing.whole.entries;
    let entries = entries.get_or_init(|| listing.files().ignored_entries(until));
    entries.as_ref().map_err(Clone::clone)
}

/// The ignored state as `wanted` asks for it, read once for every target that asks the same.
fn ignored(
    listing: &Listing<'_>,
    wanted: Wanted,
    until: Instant,
) -> Result<Arc<Ignored>, Unkeyable> {
    let files = listing.files();
    let entries = entries(listing, until)?;
    let cell = {
        let cells = listing.whole.ignored.lock();
        let mut cells = cells.unwrap_or_else(PoisonError::into_inner);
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
