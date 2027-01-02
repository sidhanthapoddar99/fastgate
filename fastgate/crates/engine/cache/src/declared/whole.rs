//! The checkout as a target's key holds it: every file that Git tracks or would add, and the
//! ignored state that its runner can see. The project's `.fastignore` rules decide which paths it
//! leaves out.

mod created;
mod found;
mod handoff;
mod kept;
mod kept_outputs;
mod left_out;
mod linked;
mod made;
mod once;
mod projected;
mod scope;

use super::listing::Listing;
use super::{Derived, Opens, Request, Sees, refusal};
use crate::Unkeyable;
use crate::files::ignored::{Counted, Entries, Ignored, Through, Wanted, Where};
use crate::files::{HEAD_LOG, Kind};
use crate::input::InputStamp;
pub use created::Created;
use fastgate_workspace::boundary::Scope;
use fastgate_workspace::config::FastIgnore;
use fastgate_workspace::select::Pattern;
pub use found::FoundFiles;
pub(crate) use handoff::WholeHandoff;
pub(super) use kept::unread;
use kept::{Kept, kept, reads, rewrites};
pub use left_out::LeftOut;
use made::Made;
pub use made::{maker, makes};
use once::Once;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Links to folders of the checkout, each with the folder it leads to, relative to its top.
type Links = Vec<(PathBuf, PathBuf)>;

/// Whose ignored files count: the target's own boundary, those that lead to it, and what the units
/// of the others make there.
type Lanes = (String, Vec<String>, Vec<Pattern>);

/// What the targets of one moment share, so that a hundred of them cost little more than one.
#[derive(Default)]
pub(super) struct Shared {
    kept: OnceLock<Result<Arc<Kept>, Unkeyable>>,
    /// Each listed link to a folder of the checkout, with that folder.
    linked: OnceLock<Arc<Links>>,
    ignored: Once<(Wanted, Option<Lanes>), Result<Arc<Ignored>, Unkeyable>>,
    through: Once<linked::Reader, Result<Through, Unkeyable>>,
    projections: projected::Projections,
}

/// Only a current, displayable entry can supply names for the refusal and its hint.
pub enum IgnoredChange {
    Named { path: String, hint: Option<String> },
    Protected,
    Removed,
}

impl IgnoredChange {
    fn of(
        now: &Ignored,
        path: &Path,
        visible: &dyn Fn(&Path) -> Option<String>,
        rules: &FastIgnore,
        advice: &dyn Fn(&Path) -> Option<String>,
    ) -> Self {
        if !now.held(path) {
            return Self::Removed;
        }
        match visible(path) {
            Some(shown) => Self::Named {
                path: shown,
                hint: advice(path).or_else(|| rules.hint(path)),
            },
            None => Self::Protected,
        }
    }

    fn reason(&self) -> String {
        match self {
            Self::Named { path, hint } => {
                let mut why = format!("the ignored `{path}` changed during the command");
                if let Some(hint) = hint {
                    why.push_str(". ");
                    why.push_str(hint);
                }
                why
            }
            Self::Protected => "1 protected ignored file changed during the command".into(),
            Self::Removed => "1 ignored file was removed during the command".into(),
        }
    }
}

/// What one comparison after a fresh run says beside its store decision.
#[derive(Default)]
pub struct Outputs {
    /// An ignored entry that was there at the start and changed during the command, with the
    /// optional advice for its `.fastignore` entry.
    pub warning: Option<IgnoredChange>,
    /// The folder of each ignored file that was there at the start and changed during the command,
    /// or the file itself at the checkout's top, relative to it.
    pub changed_in: BTreeSet<PathBuf>,
    /// The files that were written during the command, hold what they held, and that the config
    /// does not say the run writes, when they are why no pass is stored.
    pub put_back: FoundFiles,
    /// The ignored files that the key counts and that appeared during the run, which the config
    /// does not say the run writes. The pass holds them as they were before, so the next look
    /// counts them and the next run starts the target again.
    pub appeared: FoundFiles,
    /// Such files that the config says the run writes.
    pub appeared_written: FoundFiles,
    /// What every counted ignored path that appeared during the run comes to, over all of them,
    /// not only those the two lists above name.
    pub created: Created,
}

/// The whole checkout as one target's key holds it.
pub struct Whole {
    kept: Arc<Kept>,
    /// Whether a target's boundary narrowed the files, and not a check tool's own list.
    scoped: bool,
    /// The listed files that count by a stamp of their own, relative to the checkout's top.
    stamped: BTreeSet<PathBuf>,
    made: Made,
    ignored: Arc<Ignored>,
    moved: Arc<Vec<PathBuf>>,
    /// A tool's file kinds or a test boundary's exact inventory, and its digest.
    opens: Option<(Opens, [u8; 32])>,
    /// Whether the boundary counts every file Git lists in the target's reach.
    reach_all: bool,
    /// The listed links to folders, read once for the moment.
    links: Arc<Links>,
    /// The folders that the links the target reaches lead to, whose listed files it counts.
    behind: Vec<PathBuf>,
    /// When the look must be done, for a file that a scoped look did not read.
    until: Instant,
}

/// A complete set of listed operands needs no ignored inventory. Configs and
/// tools have their own stamps. Keep the wider key for additional input rules
/// or a generated operand outside this listing.
fn operands_only(request: &Request<'_>, derived: &Derived<'_>, kept: &Kept) -> bool {
    let Some(tool) = request.around.opens.filter(|tool| tool.only_operands) else {
        return false;
    };
    derived.folders.is_empty()
        && request.around.made.is_empty()
        && request.around.scripts.is_empty()
        && reads(request).is_empty()
        && rewrites(request).is_empty()
        && tool.within.as_ref().is_some_and(|files| {
            files.iter().all(|path| {
                kept.files
                    .file(path)
                    .is_some_and(|f| f.kind != Kind::Absent)
            })
        })
}

impl Whole {
    pub(super) fn of(
        request: &Request<'_>,
        (derived, stamped): (&Derived<'_>, BTreeSet<PathBuf>),
        listing: &Listing<'_>,
        until: Instant,
    ) -> Result<Self, Unkeyable> {
        let kept = kept(request, listing, until)?;
        // A test target counts what its boundary leads to, so only there it is known whether it
        // needs a path that nothing stands for.
        if request.around.opens.is_some() {
            kept.refuse(&|_| true)?;
        }
        let links = linked(listing);
        let only = operands_only(request, derived, &kept);
        let ignored = if only {
            Arc::default()
        } else {
            let folders = super::inside(listing.files().root(), derived.folders)?;
            let mut wanted = wanted(request, listing, (folders, &links), until)?;
            wanted.stamped.clone_from(&stamped);
            let one = request.targets.first().filter(|_| {
                request.around.own && request.targets.len() == 1 && request.around.opens.is_none()
            });
            let own = one.map(|name| (request, *name));
            ignored(listing, own, wanted, until)?
        };
        let opens = request.around.opens.cloned().map(|opens| {
            let digest = if only {
                kept.files.digest(&|path| opens.holds(path))
            } else {
                kept.files.digest_opening(&|_| true, Some(&opens))
            };
            (opens, digest)
        });
        Ok(Self {
            opens,
            reach_all: false,
            scoped: false,
            stamped,
            kept,
            made: Made::of(request, listing)?,
            links,
            behind: Vec::new(),
            until,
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

    pub(super) fn files(&self) -> [u8; 32] {
        let opened = self.opens.as_ref().map(|(_, digest)| *digest);
        opened.unwrap_or_else(|| self.kept.digest())
    }

    /// Whether the content of the listed file at `path` counts, and not its name alone.
    fn opens(&self, path: &Path) -> bool {
        let opens = self.opens.as_ref();
        self.kept.holds(path) && opens.is_none_or(|(opens, _)| opens.holds(path))
    }

    /// An installation inside the checkout may also be the environment
    /// the runner selected. Use its existing record in this snapshot.
    pub fn records_installation(&self, marker: &Path) -> bool {
        marker
            .strip_prefix(self.kept.files.root())
            .is_ok_and(|path| self.ignored.recorded(path))
    }

    /// The checkout's top.
    pub fn root(&self) -> &Path {
        self.kept.files.root()
    }

    /// The ignored files the key counts.
    pub fn ignored(&self) -> &Ignored {
        &self.ignored
    }

    /// Every file this group counts (listed and counted ignored), keyed by project-relative slash
    /// path with its sealed digest. Returns `None` if any counted listed file lacks a digest.
    pub(super) fn counted_files(&self) -> Option<std::collections::BTreeMap<String, [u8; 32]>> {
        let mut out = self.kept.files.counted_rows(|path| self.opens(path))?;
        let prefix = self.kept.files.prefix();
        for (path, digest) in self.ignored.counted_files() {
            let rel = crate::declared::from_project(Path::new(path), prefix);
            let name = fastgate_base::path::slashes(&rel)?;
            out.insert(name, *digest);
        }
        Some(out)
    }

    /// The ignored folders that nobody watches for this target.
    pub fn unwatched(&self) -> &[PathBuf] {
        &self.ignored.unwatched
    }

    /// Everything a pass counts that Git does not list, with `ignored` for its ignored files, and
    /// which listed files count that the config does not name. Git's changes lead to none of it.
    pub fn unlisted(&self, ignored: &Ignored) -> Counted {
        let files = &self.kept.files;
        let mut counted = ignored.record(|path| files.lists(path), files.paths());
        let folders = self.linked_folders().iter().chain(self.hidden_ends());
        counted.destinations = folders
            .filter_map(|folder| fastgate_base::path::slashes(folder))
            .collect();
        counted.reach = self.reach_all;
        counted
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

    /// `outputs` is there after a fresh run, which may add an ignored output and may have written
    /// the files its config says it writes again, if they hold what they held. What a build makes
    /// may hold what it held after a hit's two looks too. Every other input stays as it was. A file
    /// that changed wins over one put back, and a refusal for files put back names them all.
    pub(super) fn verify_unchanged(
        &self,
        after: &Self,
        outputs: Option<&mut Outputs>,
        visible: &dyn Fn(&Path) -> Option<String>,
        advice: &dyn Fn(&Path) -> Option<String>,
    ) -> Result<(), Unkeyable> {
        let again = self.rewritten(after);
        let publishing = outputs.is_some();
        let mut strict = Outputs::default();
        let out = outputs.unwrap_or(&mut strict);
        let ignored = self.compare_ignored(after, out, publishing, visible, advice);
        let counts =
            |path: &&PathBuf| !again.contains(*path) || !self.made.may_write(path, publishing);
        let mut changed = None;
        for path in self.moved(after).filter(counts) {
            if again.contains(path) {
                out.put_back.add(path.clone());
            } else {
                changed.get_or_insert(path);
            }
        }
        let changed = changed
            .map(|path| self.refuse_change(path, visible))
            .map_or(ignored, Err);
        if changed.is_err() {
            // The refusal names no file put back, so no fix for one is offered beside it.
            out.put_back = FoundFiles::default();
        }
        changed?;
        self.refuse_put_back(out, visible)?;
        let head = Path::new(HEAD_LOG);
        if after.moved.iter().any(|path| path == head) {
            return Err(refusal(
                "Git's HEAD moved during the command, so files may have come and gone",
            ));
        }
        if self.files() != after.files() {
            return Err(refusal("the checkout changed during the command"));
        }
        Ok(())
    }

    fn refuse_put_back(
        &self,
        out: &mut Outputs,
        visible: &dyn Fn(&Path) -> Option<String>,
    ) -> Result<(), Unkeyable> {
        let hint = |path: &Path| {
            let held = self.ignored.held(path);
            held.then(|| self.kept.files.exclusions().hint(path))
                .flatten()
        };
        let why = out.put_back.why_put_back(visible, hint);
        why.map_or(Ok(()), |why| Err(refusal(&why)))
    }

    /// The refusal for the file of the key at `path`, which changed or appeared during the command.
    fn refuse_change(&self, path: &Path, visible: &dyn Fn(&Path) -> Option<String>) -> Unkeyable {
        let Some(shown) = visible(path) else {
            return refusal("a protected input changed during the command");
        };
        refusal(&match self.kept.files.file(path) {
            Some(_) => format!("`{shown}` changed during the command"),
            None => format!(
                "`{shown}` appeared during the command. If a run writes it, add it to `.gitignore`"
            ),
        })
    }

    /// The files whose content counts and that moved until the later look `after`.
    fn moved<'a>(&'a self, after: &'a Self) -> impl Iterator<Item = &'a PathBuf> {
        let held = |path: &&PathBuf| self.opens(path) || after.opens(path);
        let moved = after.moved.iter();
        moved
            .filter(|path| *path != Path::new(HEAD_LOG))
            .filter(held)
    }

    /// Whether the config says that the target itself writes the file at the absolute `path` again.
    pub fn target_writes(&self, path: &Path) -> bool {
        let own = path.strip_prefix(self.kept.files.root());
        own.is_ok_and(|own| self.made.target_writes(own))
    }

    /// Whether the target's own build writes the file of `stamp`.
    pub(super) fn build_writes(&self, stamp: &InputStamp) -> bool {
        let path = self.stamped_at(stamp);
        path.is_ok_and(|path| self.made.may_write(&path, false))
    }

    /// Where the file of `stamp` lies below the checkout's top, or its absolute path outside it.
    pub(super) fn stamped_at(&self, stamp: &InputStamp) -> Result<PathBuf, PathBuf> {
        let root = self.kept.files.root();
        let path = stamp.path_from(&root.join(&self.made.project));
        let own = path.strip_prefix(root).map(Path::to_owned);
        own.map_err(|_| path)
    }

    /// The files of the key that something wrote again with the content that they had.
    fn rewritten(&self, after: &Self) -> BTreeSet<PathBuf> {
        let same = |path: &&PathBuf| self.kept.files.file(path) == after.kept.files.file(path);
        self.moved(after).filter(same).cloned().collect()
    }

    /// The digest of the stamps of the folders of declared reads, or `None` with no such folder.
    pub(super) fn folder_stamps(&self) -> Option<[u8; 32]> {
        self.ignored.folder_stamps()
    }

    /// Each folder of a declared read with the digest of its stamp, which
    /// [`Self::folder_stamps`] joins.
    pub(super) fn folder_stamp_rows(&self) -> std::collections::BTreeMap<String, String> {
        self.ignored.folder_stamp_rows()
    }

    /// Feeds what [`Whole::verify_unchanged`] compares into `hash`, but the stamps of the folders
    /// of declared reads, which [`Whole::folder_stamps`] gives.
    pub(super) fn feed_state(&self, hash: &mut Sha256) {
        for (_, part) in self.parts() {
            hash.update(part);
        }
        hash.update(self.ignored.revisions());
        hash.update(self.listed_revisions());
    }

    fn listed_revisions(&self) -> [u8; 32] {
        if self.made.nothing() && self.opens.is_none() {
            return self.kept.revisions();
        }
        let keep = |path: &Path| self.opens(path) && !self.made.holds(path);
        self.kept.files.revisions(&keep)
    }

    /// One difference supplies the changed path and the first change of an entry that was there
    /// at the start, to explain to the user, and every file put back joins `out`. Only a producer
    /// can add outputs.
    fn compare_ignored(
        &self,
        after: &Self,
        out: &mut Outputs,
        publishing: bool,
        visible: &dyn Fn(&Path) -> Option<String>,
        advice: &dyn Fn(&Path) -> Option<String>,
    ) -> Result<(), Unkeyable> {
        let now = &after.ignored;
        let mut change = None;
        let mut created = Vec::new();
        for path in self.ignored.moved(now) {
            if publishing && self.ignored.appeared(now, &path) {
                if now.declared_read(&path) {
                    return Err(refusal("a declared read appeared during the command"));
                }
                created.push(path);
                continue;
            }
            if self.ignored.same(now, &path) {
                if !self.made.may_write(&path, publishing) {
                    out.put_back.add(path);
                }
                continue;
            }
            let held = publishing && self.ignored.held(&path);
            if held && now.held(&path) {
                let folder = path
                    .parent()
                    .filter(|folder| !folder.as_os_str().is_empty());
                out.changed_in.insert(folder.unwrap_or(&path).to_owned());
            }
            let warn = held && out.warning.is_none();
            if change.is_none() || warn {
                let entry =
                    IgnoredChange::of(now, &path, visible, self.kept.files.exclusions(), advice);
                change.get_or_insert_with(|| refusal(&entry.reason()));
                if warn {
                    out.warning = Some(entry);
                }
            }
        }
        // A build that makes its files again moves the folders that hold them. Whether anything else
        // moved those after it is for [`RunInputs::verify_outputs_kept`] to say.
        let top = self.kept.files.root();
        let mut folders = self.ignored.moved_read_parents(now);
        if folders.any(|folder| !publishing || !self.made.build_makes_in(top, folder)) {
            return Err(moved_folder());
        }
        self.sort_created(created, out);
        if let Some(reason) = change {
            return Err(reason);
        }
        Ok(())
    }

    /// A path Git ignores that `keep` keeps and that changed since `since`. A folder stands for a
    /// file that is gone.
    pub fn ignored_since(
        &self,
        since: (i64, i64),
        keep: impl Fn(&Path) -> bool,
    ) -> Option<PathBuf> {
        self.ignored
            .changed_since(self.kept.files.root(), since, keep)
    }

    /// Up to `limit` files of the key that changed at or after the time `since`.
    pub(super) fn changed_since(&self, since: (i64, i64), limit: usize) -> Vec<PathBuf> {
        let changed = self.kept.files.changed_since(moment(since)).into_iter();
        let changed = changed.filter(|path| self.opens(path));
        changed.take(limit).collect()
    }

    /// Whether a name may have come to the checkout, or gone, at or after `since`.
    pub fn names_moved_since(&self, since: (i64, i64)) -> bool {
        self.kept.files.names_moved_since(moment(since))
    }

    /// Whether a file of the key, or an ignored one it counts, was written at or after `since`, or
    /// any file of the checkout went away since. The key holds only files that are there now, and
    /// one that is gone can have counted by its name, behind a link or as a tool's config.
    pub(super) fn written_since(&self, since: (i64, i64)) -> bool {
        self.written_since_except(since, |_| false)
    }

    /// Like [`Self::written_since`], skipping project-relative paths for which `skip` is true
    /// (for files whose content still matches a recipe's own record from before the check began).
    pub(super) fn written_since_except(
        &self,
        since: (i64, i64),
        skip: impl Fn(&Path) -> bool,
    ) -> bool {
        let files = &self.kept.files;
        // The key of a tool's check holds the name of every file, and a new file is a new name.
        let names = self.opens.is_some() && !self.scoped;
        let written = files.written_since(moment(since));
        written
            .iter()
            .any(|path| !skip(path) && (names || self.opens(path)))
            || self.ignored_since(since, |path| !skip(path)).is_some()
            || files.moved_away_since(moment(since))
    }
}

fn moved_folder() -> Unkeyable {
    refusal("a folder covered by a declared read changed during the command")
}

fn moment((secs, nanos): (i64, i64)) -> SystemTime {
    let secs = secs.try_into().unwrap_or_default();
    UNIX_EPOCH + Duration::new(secs, nanos.try_into().unwrap_or_default())
}

fn wanted(
    request: &Request<'_>,
    listing: &Listing<'_>,
    (folders, links): (Vec<PathBuf>, &Links),
    until: Instant,
) -> Result<Wanted, Unkeyable> {
    // Cargo's programs and vendored packages are nothing that a check tool opens. A target keyed
    // by what it reads sees them as a target keyed by the whole checkout does.
    let tool = request.around.opens;
    let every = matches!(request.over, Sees::Everything) && tool.is_none();
    // A link that Git tracks leads its readers to the folder behind it, ignored or not.
    let linked: BTreeSet<_> = links.iter().map(|(_, folder)| folder.clone()).collect();
    let entries = entries(listing, until)?;
    let (whole, beside) = linked.into_iter().partition(|folder| entries.hide(folder));
    Ok(Wanted {
        node: every || tool.is_some_and(|tool| tool.node),
        python: every || tool.is_some_and(|tool| tool.python),
        vendor: every,
        programs: every,
        seen: match request.over {
            Sees::Everything => Where::All,
            Sees::Folders => Where::Within([folders, beside].concat()),
        },
        project: PathBuf::from(&listing.place.repo.prefix),
        // A file the run writes again counts at the start even where Git would leave it out.
        also: rewrites(request),
        reads: reads(request),
        whole,
        stamped: BTreeSet::new(),
        scripts: request.around.scripts.to_vec(),
        // Only a walk over some folders leaves any out.
        through: Through::default(),
        made: request.around.made.to_vec(),
        outputs: request.around.outputs.to_vec(),
        // Only a check tool's own list narrows what ignored files count.
        opens: tool.cloned(),
    })
}

/// The listed links to folders, resolved once for all targets of the moment.
fn linked(listing: &Listing<'_>) -> Arc<Links> {
    let links = listing
        .whole
        .linked
        .get_or_init(|| Arc::new(listing.files().folder_links()));
    Arc::clone(links)
}

/// What Git ignores, asked once for all targets and views of the moment.
pub(super) fn entries(listing: &Listing<'_>, until: Instant) -> Result<Arc<Entries>, Unkeyable> {
    listing.observed.entries(listing.files(), until)
}

fn boundary(request: &Request<'_>, name: &str) -> Result<String, Unkeyable> {
    request
        .project
        .target
        .get(name)
        .and_then(|t| t.value.boundary.as_ref())
        .map(|b| b.value.clone())
        .ok_or_else(|| refusal("no boundary for the requested target"))
}

/// The ignored state as `wanted` asks for it, within the boundary of the target `own` or in the
/// whole checkout, read once for every target that asks the same.
fn ignored(
    listing: &Listing<'_>,
    own: Option<(&Request<'_>, &str)>,
    mut wanted: Wanted,
    until: Instant,
) -> Result<Arc<Ignored>, Unkeyable> {
    let files = listing.files();
    let entries = entries(listing, until)?;
    // A different leaf of the same boundaries needs the same walk if every other
    // input (reads, outputs, folders and tool filters) also agrees.
    let lanes = own.map(|(request, name)| -> Result<Lanes, Unkeyable> {
        let led = request
            .compiled
            .boundaries(name)
            .into_iter()
            .map(str::to_owned);
        Ok((
            boundary(request, name)?,
            led.collect(),
            request.around.made_beside.to_vec(),
        ))
    });
    let lanes = lanes.transpose()?;
    // These patterns are already project-relative. Their source locations
    // are for config diagnostics, not part of what the walk can see.
    for rule in wanted
        .reads
        .iter_mut()
        .chain(&mut wanted.also)
        .chain(&mut wanted.made)
    {
        *rule = fastgate_workspace::select::Pattern::in_file(
            std::mem::take(&mut rule.glob),
            Path::new(""),
        );
    }
    if let Some(((request, target), (boundary, ..))) = own.zip(lanes.as_ref()) {
        let leads = request.compiled.leads();
        let reader = linked::Reader::new(target, boundary.clone(), &wanted);
        let same = |known: &linked::Reader, reader: &linked::Reader| known.same(reader, leads);
        let find = |_: &_| linked::through(listing, request, &linked(listing), &entries);
        wanted.through = listing.whole.through.get(reader, same, find)?;
    }
    let read = |(wanted, _): &(Wanted, _)| {
        let scope = own.map(|(request, name)| {
            let config = (request.project, request.compiled);
            Scope::counted(config, name, request.around.made_beside)
        });
        let scope = scope.transpose().map_err(Unkeyable::new)?;
        files
            .ignored_for(&entries, wanted, until, (scope, &listing.observed))
            .map(Arc::new)
    };
    let question = (wanted, lanes);
    listing.whole.ignored.get(question, PartialEq::eq, read)
}
