//! What stands in the key for the files that Git ignores.
//!
//! Every ignored folder that a test can read counts file by file, but for the few kinds that are
//! known: an installed package folder counts by what its package manager wrote down, Cargo's
//! build folder by the programs in it, and a cache not at all.

mod cover;
mod glob;
mod moved;
mod node;
mod observed;
mod output;
mod packages;
mod python;
mod walk;

use super::scan::look;
use super::seen::Look;
use super::{Files, Opens, Stop};
use crate::Unkeyable;
use crate::key::feed;
use crate::outputs::Outputs;
use fastgate_workspace::boundary::Scope;
use fastgate_workspace::select::Pattern;
use glob::Globs;
use output::Output;
use packages::Packages;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use walk::Walk;
pub use observed::Observation;
pub use walk::runs as is_program;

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
    /// What the target or one of its steps says it reads. A pattern that begins with a wildcard
    /// reaches into no folder of a known kind.
    pub reads: Vec<Pattern>,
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
    /// The ignored folders that were looked into.
    folders: Vec<String>,
    /// Those that count by what was installed there.
    packages: Vec<String>,
    /// Ignored folders and files that are not in the key, sorted.
    pub unwatched: Vec<PathBuf>,
    /// Unrecorded files and folder roots to observe during a test.
    pub(crate) uncovered: Vec<PathBuf>,
    /// Credential files that count by size and time, because fastgate never opens one.
    pub unopened: Vec<PathBuf>,
    /// Each link to a folder of the checkout that the walk met where the key looks, with the folder
    /// it leads to, both relative to the checkout's top.
    pub(crate) links: Vec<(PathBuf, PathBuf)>,
    /// The counted files that the config names, relative to the checkout's top, sorted.
    named: Vec<String>,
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
    unwatched: Vec<PathBuf>,
    uncovered: Vec<PathBuf>,
    unopened: Vec<PathBuf>,
    links: Vec<(PathBuf, PathBuf)>,
    named: Vec<String>,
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
            unwatched: self.unwatched.clone(),
            uncovered: self.uncovered.clone(),
            unopened: self.unopened.clone(),
            links: self.links.clone(),
            named: self.named.clone(),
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
            folders: handoff.folders,
            packages: handoff.packages,
            unwatched: handoff.unwatched,
            uncovered: handoff.uncovered,
            unopened: handoff.unopened,
            links: handoff.links,
            named: handoff.named,
        }
    }
}

type Digests = BTreeMap<String, [u8; 32]>;

/// What Git ignored in a checkout at one moment, so that several questions about that moment ask
/// Git once.
pub struct Entries {
    ignored: Vec<Entry>,
    /// Folders without any file that Git does not ignore. No list of files shows that one is there.
    empty: Vec<String>,
}

#[derive(Clone)]
struct Entry {
    /// Relative to the checkout's top.
    path: String,
    folder: bool,
}

impl Entries {
    /// Builds an ignored inventory from `(path, is_folder)` pairs without touching the filesystem.
    pub fn from_paths(entries: impl IntoIterator<Item = (String, bool)>) -> Self {
        Self {
            ignored: entries
                .into_iter()
                .map(|(path, folder)| Entry { path, folder })
                .collect(),
            empty: Vec::new(),
        }
    }

    /// Every Git-ignored path relative to the checkout's top, with whether it is a folder.
    pub fn iter(&self) -> impl Iterator<Item = (&str, bool)> {
        self.ignored
            .iter()
            .map(|entry| (entry.path.as_str(), entry.folder))
    }
}

impl Files {
    /// Asks Git what it ignores now.
    pub fn ignored_entries(&self, until: Instant) -> Result<Entries, Unkeyable> {
        let _timer = fastgate_base::trace::span("cache_ignored_list");
        fastgate_base::trace::record_ignored_inventory();
        #[cfg(test)]
        super::tests::read_on_disk(super::tests::OnDisk::Inventory, &self.root);
        let (mut entries, mut empty) = (Vec::new(), Vec::new());
        for tree in &self.trees {
            let ignored = tree.ignored(until)?;
            let folders = tree.folders.iter().map(|path| tree.prefix.clone() + path);
            empty.extend(folders.filter(|path| {
                let path = path.trim_end_matches('/');
                !self.nested.contains(path) && !self.holds_folder(Path::new(path))
            }));
            for path in ignored {
                let path = tree.prefix.clone() + &path;
                let (path, folder) = match path.strip_suffix('/') {
                    Some(folder) => (folder.to_owned(), true),
                    // A worktree often links its packages to those of another one.
                    None => (path.clone(), self.root.join(&path).is_dir()),
                };
                entries.push(Entry { path, folder });
            }
        }
        Ok(Entries {
            ignored: entries,
            empty,
        })
    }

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
            change_time,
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

    /// The digest of the build output, the loose files and the folders that can be empty.
    pub fn files(&self) -> [u8; 32] {
        digest(&self.files)
    }

    /// The counted files that `reads`, a boundary's `include` or `rewrites`
    /// names, relative to the checkout's top, sorted.
    pub fn named(&self) -> &[String] {
        &self.named
    }

    /// The digest of every revision. It never holds in another checkout.
    pub fn revisions(&self) -> [u8; 32] {
        let files = digest(&self.revisions);
        if self.read_parents.is_empty() {
            return files;
        }
        super::stamp::sealed(&[&files, &digest(&self.read_parents)])
    }
}

impl Entries {
    /// Whether Git ignores the folder at `path`, or one above it.
    pub fn hide(&self, path: &Path) -> bool {
        let mut folders = self.ignored.iter().filter(|entry| entry.folder);
        folders.any(|entry| path.starts_with(&entry.path))
    }
}

fn digest(digests: &Digests) -> [u8; 32] {
    let mut hash = Sha256::new();
    for (path, digest) in digests {
        feed(&mut hash, path.as_bytes(), digest);
    }
    hash.finalize().into()
}

fn collect(
    entries: &Entries,
    wanted: &Wanted,
    (globs, outputs): (Globs, &Outputs),
    (look, files, index): (&Arc<Look>, &Files, &Path),
    change_time: bool,
) -> Result<Ignored, Stop> {
    let _timer = fastgate_base::trace::span("cache_ignored_walk");
    fastgate_base::trace::record_ignored_walk();
    let mut walk = Walk::new(look, (wanted, &globs, outputs), &files.repo);
    let mut loose = Vec::new();
    for Entry { path, folder } in &entries.ignored {
        if walk.proof(path, *folder).is_some() {
            continue;
        }
        if *folder {
            walk.ignored_folder(path)?;
            continue;
        }
        if walk.loose(path)? {
            loose.push(path.clone());
        }
    }
    for path in entries.empty.iter().map(|path| path.trim_end_matches('/')) {
        // Git names a folder here too that holds only ignored ones, which were walked above.
        let mut ignored = entries.ignored.iter();
        if !walk.output(path) && !ignored.any(|entry| Path::new(&entry.path).starts_with(path)) {
            walk.empty_folder(path)?;
        }
    }
    if wanted.node
        && !look
            .exclude
            .skips(&wanted.project.join("node_modules"), true)
    {
        node::above(look, &mut walk)?;
    }
    let read_parents = walk.explicit_reads(files, entries, &loose)?;
    let guard_programs = !change_time && walk.over_listing_limit();
    let links = walk.linked_folders();
    let Walk {
        folders,
        packages,
        installed,
        mut unwatched,
        mut uncovered,
        counted,
        folder_links,
        chains,
        cover,
        ..
    } = walk;
    unwatched.sort_unstable();
    uncovered.sort_unstable();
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
    let counted = counted.into_iter().map(|path| (path + "/", [0; 32]));
    read.files.extend(counted);
    let mut revisions = packages.revisions;
    revisions.extend(read.revisions);
    // Only a config that names something can name a counted file. A folder's entry ends with a
    // slash and names no file.
    let names = !wanted.also.is_empty() || !wanted.reads.is_empty() || !wanted.whole.is_empty();
    let named = (names || globs.scoped()).then(|| {
        let named = read.files.keys();
        let named = named.filter(|path| !path.ends_with('/') && globs.named(path));
        named.cloned().collect()
    });
    let named = named.unwrap_or_default();
    Ok(Ignored {
        read_parents,
        reads: Some(globs.into_reads()),
        named,
        installed: packages.content,
        visited: cover.listed,
        files: read.files,
        revisions,
        folders: looked,
        packages: installed,
        unwatched,
        uncovered,
        unopened: read.unopened,
        links,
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
fn noise(path: &str, link: bool) -> bool {
    let name = name(path);
    let left = name == ".DS_Store"
        || name.starts_with(".coverage")
        || NOISE.iter().any(|ending| name.ends_with(ending));
    !link && left
}
