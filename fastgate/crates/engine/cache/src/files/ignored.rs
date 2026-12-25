//! What stands in the key for the files that Git ignores.
//!
//! Every ignored folder that a test can read counts file by file, but for the few kinds that are
//! known: an installed package folder counts by what its package manager wrote down, Cargo's
//! build folder by the programs in it, and a cache not at all.

mod cargo;
mod cover;
mod glob;
mod moved;
mod node;
mod observed;
mod output;
mod packages;
mod python;
mod record;
mod walk;

use super::scan::look;
use super::seen::Look;
use super::{Files, Opens, Stop};
use crate::Unkeyable;
use crate::key::feed;
use crate::outputs::Outputs;
pub use cargo::{cargo_left, cargo_sources};
use fastgate_workspace::boundary::Scope;
use fastgate_workspace::select::Pattern;
pub(crate) use glob::Globs;
pub(crate) use observed::Began;
use observed::Entry;
pub use observed::{Entries, Observation};
use output::Output;
use packages::Packages;
pub use record::{Counted, Recheck};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
pub use walk::runs as is_program;
use walk::{Phase, Walk};

/// What stands for a folder that this user may not open.
const SHUT: [u8; 32] = [1; 32];

/// Files that tools and editors leave, and that no test reads.
const NOISE: &[&str] = &[".log", ".pyc", ".pyo", ".tsbuildinfo", ".swp", ".swo", "~"];

/// The ignored state that one runner's tests can see. A runner asks only for what its tests read,
/// so a Rust target keeps its pass in a worktree with no `node_modules`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wanted {
    pub node: bool,
    pub python: bool,
    pub vendor: bool,
    /// The programs that Cargo built.
    pub programs: bool,
    /// Where an ignored folder or file counts though the config does not name it.
    pub seen: Where,
    /// The project's folder, relative to the checkout's top. The globs below begin there.
    pub project: PathBuf,
    /// Ignored files and folders that a rewrite names. They count also where an excluded
    /// name lies on the way.
    pub also: Vec<Pattern>,
    /// What the target or one of its steps says it reads. A pattern reaches into no folder of a
    /// known kind that it does not spell out, and neither into one that `.fastignore` names.
    pub reads: Vec<Pattern>,
    /// The listed files among them that the config does not name for the target itself, relative to
    /// the checkout's top.
    pub stamped: BTreeSet<PathBuf>,
    /// The files that a command names, relative to the checkout's top.
    pub scripts: Vec<PathBuf>,
    /// Where a link in an ignored folder leads the target on, though nothing else there counts.
    pub through: Through,
    /// Folders that count whole wherever they lie, relative to the checkout's top.
    pub whole: Vec<PathBuf>,
    /// What the steps before the target write. Their inputs stand for it, so it does not count.
    pub made: Vec<Pattern>,
    /// The absolute folders that the target's tools write, which may not exist yet. They do not
    /// count.
    pub outputs: Vec<PathBuf>,
    /// The only files that count by content, for a tool that opens no others.
    pub opens: Option<Opens>,
}

/// The ignored folders in which only the links count for a target.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Through {
    /// The folders that a link the target reaches leads to, relative to the checkout's top. Each
    /// ignored folder in one of them counts so.
    pub folders: Vec<PathBuf>,
    /// The ignored entries that a rule leads from to the target.
    pub entries: Vec<String>,
}

/// A checkout-relative name is displayable only after both the credential
/// path policy and the caller's current secret filter have allowed it.
pub fn visible_ignored(name: &str, sensitive: impl Fn(&str) -> bool) -> bool {
    !fastgate_base::forbidden(Path::new(name))
        && fastgate_base::path::checkout_label(name.trim_end_matches('/'))
        && !sensitive(name)
}

/// Use checkout spelling for the same protection rules on every platform.
pub fn visible_path(path: &Path, sensitive: impl Fn(&str) -> bool) -> Option<String> {
    let name = fastgate_base::path::slashes(path)?;
    visible_ignored(&name, sensitive).then_some(name)
}

/// Where in the checkout an ignored path counts.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Where {
    #[default]
    None,
    /// Only in these folders, relative to the checkout's top.
    Within(Vec<PathBuf>),
    All,
}

pub struct Ignored {
    pub(super) installed: Digests,
    // Directories visited by this look, including those with no retained file.
    pub(super) visited: Vec<String>,
    files: Digests,
    /// The revision of everything above, which also shows a change that was undone.
    pub(super) revisions: Digests,
    /// Directory revisions for declared reads, compared only within a run.
    pub(super) read_parents: Digests,
    /// Only the final look classifies new entries. Handed-off starts never publish outputs.
    reads: Option<(PathBuf, crate::globs::GlobScope)>,
    /// The files that a command names. A handed-off start does not know them.
    scripts: Option<BTreeSet<PathBuf>>,
    /// The ignored folders that were looked into.
    folders: Vec<String>,
    /// Those that count by what was installed there.
    packages: Vec<String>,
    /// Whether a new folder of Node packages would count so, and one of Python packages.
    homes: (bool, bool),
    /// Ignored folders and files that are not in the key, sorted.
    pub unwatched: Vec<PathBuf>,
    /// Unrecorded files and folder roots to observe during a test.
    pub(crate) uncovered: Vec<PathBuf>,
    /// Credential files that count by size and time, because fastgate never opens one.
    pub unopened: Vec<PathBuf>,
    /// Each link to a folder of the checkout that the walk met where the key looks, with the folder
    /// it leads to, both relative to the checkout's top.
    pub(crate) links: Vec<(PathBuf, PathBuf)>,
    /// What each counted link whose own chain was followed leads to, relative to the checkout's top.
    pub(crate) ends: Vec<PathBuf>,
}

/// Serializable ignored-state inventory for coordinator-to-worker handoff inside one run.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct IgnoredHandoff {
    installed: Digests,
    files: Digests,
    revisions: Digests,
    read_parents: Digests,
    folders: Vec<String>,
    packages: Vec<String>,
    homes: (bool, bool),
    unwatched: Vec<PathBuf>,
    uncovered: Vec<PathBuf>,
    unopened: Vec<PathBuf>,
    links: Vec<(PathBuf, PathBuf)>,
    ends: Vec<PathBuf>,
}

impl Ignored {
    pub(crate) fn to_handoff(&self) -> IgnoredHandoff {
        IgnoredHandoff {
            installed: self.installed.clone(),
            files: self.files.clone(),
            revisions: self.revisions.clone(),
            read_parents: self.read_parents.clone(),
            folders: self.folders.clone(),
            packages: self.packages.clone(),
            homes: self.homes,
            unwatched: self.unwatched.clone(),
            uncovered: self.uncovered.clone(),
            unopened: self.unopened.clone(),
            links: self.links.clone(),
            ends: self.ends.clone(),
        }
    }

    pub(crate) fn from_handoff(handoff: IgnoredHandoff) -> Self {
        Self {
            installed: handoff.installed,
            visited: Vec::new(),
            files: handoff.files,
            revisions: handoff.revisions,
            read_parents: handoff.read_parents,
            reads: None,
            scripts: None,
            folders: handoff.folders,
            packages: handoff.packages,
            homes: handoff.homes,
            unwatched: handoff.unwatched,
            uncovered: handoff.uncovered,
            unopened: handoff.unopened,
            links: handoff.links,
            ends: handoff.ends,
        }
    }
}

type Digests = BTreeMap<String, [u8; 32]>;

impl Files {
    /// The ignored state of this look's checkout, as `wanted` asks for it.
    pub fn ignored(
        &self,
        entries: &Entries,
        wanted: &Wanted,
        until: Instant,
    ) -> Result<Ignored, Unkeyable> {
        self.ignored_for(entries, wanted, until, (None, &Arc::default()))
    }

    /// The ignored state as [`Files::ignored`] gives it, for a boundary's `scope`, reading the disk
    /// through `observed`, which the walks of this look's moment share.
    pub(crate) fn ignored_for(
        &self,
        entries: &Entries,
        wanted: &Wanted,
        until: Instant,
        (scope, observed): (Option<Scope>, &Arc<Observation>),
    ) -> Result<Ignored, Unkeyable> {
        self.ignored_with_change_time(entries, wanted, until, (scope, observed), cfg!(unix))
    }

    pub(in crate::files) fn ignored_with_change_time(
        &self,
        entries: &Entries,
        wanted: &Wanted,
        until: Instant,
        (scope, observed): (Option<Scope>, &Arc<Observation>),
        change_time: bool,
    ) -> Result<Ignored, Unkeyable> {
        let look = Look {
            observed: Some(Arc::clone(observed)),
            ..look(&self.root, &self.exclude, until)
        };
        let look = Arc::new(look);
        let filter = filter(self, entries, wanted, scope.as_ref());
        let filter = format!("{}:{filter:016x}", observed.id());
        let globs = Globs::of(wanted, scope)?;
        let made = &wanted.made;
        let outputs = Outputs::new(
            &self.root,
            &wanted.project,
            &wanted.outputs,
            &self.exclude,
            made,
        )?;
        let index = self.ignored_index(wanted);
        Ok(collect(
            entries,
            wanted,
            (globs, &outputs),
            (&look, self, &index),
            (change_time, filter),
        )?)
    }

    /// The packages of the Python environment in `home`, wherever it lies. One that reads code
    /// from outside itself and this checkout has no answer.
    pub fn python_environment(&self, home: &Path, until: Instant) -> Result<[u8; 32], Unkeyable> {
        self.packages(until, |look, found| python::environment(look, home, found))
    }

    /// Whether this virtual environment has no path hooks or pytest plugins.
    /// Failure to inspect it rules out narrowing, even when its digest is available.
    pub fn plain_pytest(&self, home: &Path, until: Instant) -> bool {
        python::plain(&look(&self.root, &self.exclude, until), home).unwrap_or(false)
    }

    /// The packages that a Python outside any environment finds. `programs` are the places where
    /// it lies, and `user` is the folder of the user's own packages.
    pub fn system_python(
        &self,
        programs: &[PathBuf],
        user: Option<&Path>,
        until: Instant,
    ) -> Result<[u8; 32], Unkeyable> {
        self.packages(until, |look, found| {
            python::system(look, programs, user, found)
        })
    }

    fn packages(
        &self,
        until: Instant,
        read: impl FnOnce(&Look, &mut Packages) -> Result<(), Stop>,
    ) -> Result<[u8; 32], Unkeyable> {
        let mut found = Packages::default();
        read(&look(&self.root, &self.exclude, until), &mut found)?;
        Ok(digest(&found.content))
    }

    /// Where the stamps of ignored files that were read are kept, for each scope on its own.
    pub(in crate::files) fn ignored_index(&self, wanted: &Wanted) -> PathBuf {
        let scope = format!("\0ignored {:?}", wanted.seen);
        super::store::scoped_path(&self.folder, &self.root, &self.exclude, &scope)
    }
}

impl Ignored {
    /// Whether the install inventory already read this package manager record.
    pub(crate) fn recorded(&self, path: &Path) -> bool {
        fastgate_base::path::slashes(path).is_some_and(|name| self.installed.contains_key(&name))
    }

    /// The digest of the installed packages.
    pub fn installed(&self) -> [u8; 32] {
        digest(&self.installed)
    }

    pub(crate) fn counted(&self) -> &Digests {
        &self.files
    }

    /// The digest of what only one of this look and `known` counts, or both count with another
    /// content.
    pub fn beyond(&self, known: &Self) -> [u8; 32] {
        let mut hash = Sha256::new();
        for (one, other) in [
            (&self.installed, &known.installed),
            (&known.installed, &self.installed),
            (&self.files, &known.files),
            (&known.files, &self.files),
        ] {
            let own = one
                .iter()
                .filter(|(path, held)| other.get(*path) != Some(held));
            hash.update(digest(own));
        }
        hash.finalize().into()
    }

    /// The digest of the build output, the loose files and the folders that can be empty.
    pub fn files(&self) -> [u8; 32] {
        digest(&self.files)
    }

    /// The digest of every counted file's revision. It never holds in another checkout. The
    /// folders of declared reads are not in it: two looks compare it after the steps ended or
    /// across processes, when these file rows already hold every file a read reaches, while a
    /// folder's stamp moves with any new name in it, such as a build folder a tool makes beside a
    /// manifest, and the set of folders with an empty one below a `**` read. A look that brackets
    /// a command compares the folders' stamps with [`Self::moved_read_parents`], and the steps' own
    /// proof keeps them too.
    pub fn revisions(&self) -> [u8; 32] {
        digest(&self.revisions)
    }

    /// Feeds everything that the key holds of the ignored files, and their revisions, into `hash`,
    /// but not the paths that `leaves_out` accepts.
    pub(crate) fn feed_beside(&self, hash: &mut Sha256, leaves_out: &dyn Fn(&Path) -> bool) {
        for rows in [&self.installed, &self.files, &self.revisions] {
            // A folder that counts by its name ends in `/`.
            let left = |path: &str| leaves_out(Path::new(path.trim_end_matches('/')));
            hash.update(digest(rows.iter().filter(|(path, _)| !left(path))));
        }
    }

    /// The digest of what the ignored files hold, whoever wrote them again, but not of the paths that
    /// `leaves_out` accepts.
    pub(crate) fn content_beside(&self, leaves_out: &dyn Fn(&Path) -> bool) -> [u8; 32] {
        let rows = self.installed.iter().chain(&self.files);
        digest(rows.filter(|(path, _)| !leaves_out(Path::new(path.trim_end_matches('/')))))
    }

    /// The digest of the stamp of every folder of a declared read, or `None` with no such folder.
    /// A folder's stamp moves when a name in it is made, even one made and removed again, so a
    /// check that must see what happened between two looks compares it beside the files.
    pub fn folder_stamps(&self) -> Option<[u8; 32]> {
        (!self.read_parents.is_empty()).then(|| digest(&self.read_parents))
    }

    /// Each folder of a declared read, relative to the checkout's top, with the digest of its
    /// stamp in hex, so two looks can name the folder whose stamp moved.
    pub fn folder_stamp_rows(&self) -> BTreeMap<String, String> {
        let row =
            |(path, stamp): (&String, &[u8; 32])| (path.clone(), fastgate_base::hex::encode(stamp));
        self.read_parents.iter().map(row).collect()
    }
}

fn digest<'d>(digests: impl IntoIterator<Item = (&'d String, &'d [u8; 32])>) -> [u8; 32] {
    let mut hash = Sha256::new();
    for (path, digest) in digests {
        feed(&mut hash, path.as_bytes(), digest);
    }
    hash.finalize().into()
}

/// Takes what counts of every path Git named as ignored, and returns the loose files that count.
fn named(walk: &mut Walk<'_>, entries: &Entries) -> Result<Vec<String>, Stop> {
    let mut loose = Vec::new();
    for Entry { path, folder } in &entries.ignored {
        let proof = walk.timed(Phase::Proofs, |walk| walk.proof(path, *folder));
        if walk.left_to_watch(path, proof) {
            continue;
        }
        if *folder {
            walk.ignored_folder(path)?;
            continue;
        }
        if walk.timed(Phase::Loose, |walk| walk.loose(path))? {
            loose.push(path.clone());
        }
    }
    for path in entries.empty.iter().map(|path| path.trim_end_matches('/')) {
        // Git names a folder here too that holds only ignored ones, which were walked above.
        if !walk.output(path) && !entries.holds(path) {
            walk.timed(Phase::EmptyFolders, |walk| walk.empty_folder(path))?;
        }
    }
    Ok(loose)
}

/// What decides a walk's answer besides the disk: the checkout and its `.fastignore`, Git's list
/// of ignored entries, what the runner wants and the boundary's scope. Walks of one observation
/// with the same value walk alike.
fn filter(files: &Files, entries: &Entries, wanted: &Wanted, scope: Option<&Scope>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut state = std::hash::DefaultHasher::new();
    files.root.hash(&mut state);
    files.exclude.digest().hash(&mut state);
    std::ptr::from_ref(entries).hash(&mut state);
    format!("{wanted:?}").hash(&mut state);
    scope.hash(&mut state);
    state.finish()
}

fn collect(
    entries: &Entries,
    wanted: &Wanted,
    (globs, outputs): (Globs, &Outputs),
    (look, files, index): (&Arc<Look>, &Files, &Path),
    (change_time, filter): (bool, String),
) -> Result<Ignored, Stop> {
    let _timer = fastgate_base::trace::span("cache_ignored_walk");
    // One row per filter of an observation: its calls count the walks that filter served.
    let _filter = fastgate_base::trace::agg_target_span("cache_ignored_walk_filter", filter);
    let started = fastgate_base::trace::now_us();
    fastgate_base::trace::record_ignored_walk();
    let mut walk = Walk::new(look, (wanted, &globs, outputs), &files.repo);
    let loose = named(&mut walk, entries)?;
    walk.timed(Phase::LinkedFolders, |walk| {
        walk.follow_links(files, entries)
    })?;
    if wanted.node
        && !look
            .exclude
            .skips(&wanted.project.join("node_modules"), true)
    {
        walk.timed(Phase::NodeAbove, |walk| node::above(look, walk))?;
    }
    let reads = |walk: &mut Walk<'_>| walk.explicit_reads(files, entries, &loose);
    let read_parents = walk.timed(Phase::ExplicitReads, reads)?;
    let guard_programs = !change_time && walk.over_listing_limit();
    let mut links = walk.timed(Phase::LinkedFolders, Walk::linked_folders);
    links.extend(python::named(look, files, &walk.packages)?);
    walk.phases
        .record((started, fastgate_base::trace::now_us()));
    let Walk {
        folders,
        packages,
        installed,
        mut unwatched,
        mut uncovered,
        counted,
        shut,
        folder_links,
        chains,
        ends,
        cover,
        ..
    } = walk;
    unwatched.sort_unstable();
    uncovered.sort_unstable();
    uncovered.dedup();
    let looked = folders.iter().map(|folder| folder.path.clone()).collect();
    // A link to a folder counts by its text wherever the walk took it, a cache's name included, so
    // a link that leads elsewhere changes the key though neither folder changed.
    let mut aliases = folder_links;
    aliases.extend(chains.keys().cloned());
    let output = Output {
        folders,
        loose,
        links: aliases.into_iter().collect(),
        cover,
    };
    drop(_timer);
    let (mut read, cover) = output.read(look, index, wanted.opens.as_ref(), guard_programs)?;
    for (name, chain) in chains {
        chain.bind(&name, &mut read)?;
    }
    // The slash keeps a folder apart from a file of the same name.
    let content = |path: &String| if shut.contains(path) { SHUT } else { [0; 32] };
    let counted = counted.into_iter().map(|path| {
        let content = content(&path);
        (path + "/", content)
    });
    read.files.extend(counted);
    let mut revisions = packages.revisions;
    revisions.extend(read.revisions);
    revisions.extend(shut.iter().map(|path| (format!("{path}/"), SHUT)));
    Ok(Ignored {
        read_parents,
        reads: Some(globs.into_reads()),
        scripts: Some(wanted.scripts.iter().cloned().collect()),
        installed: packages.content,
        visited: cover.listed,
        files: read.files,
        revisions,
        folders: looked,
        packages: installed,
        homes: (wanted.node, wanted.python),
        unwatched,
        uncovered,
        unopened: read.unopened,
        links,
        ends: ends.into_iter().collect(),
    })
}

impl Where {
    fn takes(&self, path: &str) -> bool {
        match self {
            Self::None => false,
            Self::Within(folders) => folders
                .iter()
                .any(|folder| Path::new(path).starts_with(folder)),
            Self::All => true,
        }
    }

    /// Whether a folder that counts lies in the one at `path`.
    fn below(&self, path: &str) -> bool {
        matches!(self, Self::Within(folders) if folders.iter().any(|folder| folder.starts_with(path)))
    }
}

/// The last part of `path`, also of one that ends in the slash that keeps an empty folder apart
/// from a file of the same name.
fn name(path: &str) -> &str {
    let path = path.strip_suffix('/').unwrap_or(path);
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

/// Whether the file at `path` is one that tools and editors leave. A link never is, because it can
/// lead to a folder whose files count, whatever its name.
pub fn noise(path: &str, link: bool) -> bool {
    let name = name(path);
    let left = name == ".DS_Store"
        || name.starts_with(".coverage")
        || NOISE.iter().any(|ending| name.ends_with(ending));
    !link && left
}
