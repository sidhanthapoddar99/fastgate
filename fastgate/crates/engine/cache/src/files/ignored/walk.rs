//! Select ignored inputs within a shared entry budget and deadline.
//! A target runs fresh if the walk cannot finish within both limits.

mod kind;
mod links;
mod list;
mod phases;
mod reads;
mod stores;
#[cfg(test)]
mod tests;
pub use kind::runs;
pub(super) use kind::runs_by_name;
pub(super) use links::Chain;

use super::cover::Cover;
use super::glob::Globs;
use super::packages::Packages;
use super::{Wanted, name, node, noise, python};
use crate::files::Stop;
use crate::files::seen::Look;
use crate::files::stamp::refused;
use crate::outputs::{Outputs, Proof};
use fastgate_base::ignored::cargo_builds_in;
use fastgate_workspace::config::IgnoreDecision;
use fastgate_workspace::git::Repo;
use kind::{Child, Kind, known};
use list::CargoFolder;
pub(super) use list::MOST_BUFFERED;
pub(super) use phases::Phase;
use phases::Phases;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Which files of a folder count.
#[derive(Clone, Copy, PartialEq)]
enum Take {
    /// Those that the config names.
    Named,
    /// Those that the runner's tests can see.
    Seen,
    /// All of them, because the config names the folder.
    Whole,
}

/// A folder still to visit, how much of it counts, and whether its output proof already found
/// none.
type Queued = (String, Take, bool);

/// The files that count in one folder that Git ignores.
#[derive(Default)]
pub(super) struct Folder {
    pub(super) path: String,
    pub(super) files: Vec<String>,
    pub(super) bytes: u64,
}

pub(super) struct Walk<'a> {
    look: &'a Look,
    wanted: &'a Wanted,
    /// Asked by [`Walk::globs`], because a store that a read opened has globs of its own.
    globs: &'a Globs,
    stores: BTreeMap<String, Globs>,
    outputs: &'a Outputs,
    repo: &'a Repo,
    pub(super) folders: Vec<Folder>,
    pub(super) packages: Packages,
    /// The folders that count by what was installed there.
    pub(super) installed: Vec<String>,
    /// Folders and files that nobody watches.
    pub(super) unwatched: Vec<PathBuf>,
    pub(super) uncovered: Vec<PathBuf>,
    /// Every folder that counts and is empty or holds a file of its own, also one whose files do
    /// not count. A test that writes into it fails in a checkout that lacks it. One that holds only
    /// folders is there when they are, and says nothing when all of them are caches or when CTest
    /// alone writes there.
    pub(super) counted: Vec<String>,
    /// The folders among them that this user may not open.
    pub(super) shut: BTreeSet<String>,
    /// The links to folders that lie where the key looks, whatever the walk makes of them. What
    /// lies behind one counts where it lies, which a key over some folders may not hold.
    pub(super) folder_links: BTreeSet<String>,
    /// Links whose intermediate hops must count with the outer link text.
    pub(super) chains: BTreeMap<String, Chain>,
    /// What those lead to, and the folders that a chain passes, relative to the checkout's top.
    pub(super) ends: BTreeSet<PathBuf>,
    /// Where each link the walk asked about leads, resolved once: `None` when it leads nowhere.
    resolved: BTreeMap<String, Option<PathBuf>>,
    /// Physical parents along declared routes, including between links.
    read_routes: BTreeSet<PathBuf>,
    /// Pending Cargo listings. A platform can also hold profile folders.
    programs: BTreeMap<String, CargoFolder>,
    /// Generated package folders count in full, even inside a narrower read.
    generated: BTreeSet<String>,
    /// The folders the walk listed and what they held.
    pub(super) cover: Cover,
    /// Where the walk spent its time.
    pub(super) phases: Phases,
    /// The former listing budget, solely for Windows program eligibility.
    inspected: usize,
    /// How many entries the walk kept in all.
    entries: usize,
}

impl<'a> Walk<'a> {
    pub(super) fn new(
        look: &'a Look,
        (wanted, globs, outputs): (&'a Wanted, &'a Globs, &'a Outputs),
        repo: &'a Repo,
    ) -> Self {
        Self {
            look,
            wanted,
            globs,
            stores: BTreeMap::new(),
            outputs,
            repo,
            folders: Vec::new(),
            packages: Packages::default(),
            installed: Vec::new(),
            unwatched: Vec::new(),
            uncovered: Vec::new(),
            counted: Vec::new(),
            shut: BTreeSet::new(),
            folder_links: BTreeSet::new(),
            chains: BTreeMap::new(),
            ends: BTreeSet::new(),
            resolved: BTreeMap::new(),
            read_routes: BTreeSet::new(),
            programs: BTreeMap::new(),
            generated: BTreeSet::new(),
            cover: Cover::default(),
            phases: Phases::default(),
            inspected: 0,
            entries: 0,
        }
    }

    /// Runs `work`, adding its time to `phase`.
    pub(super) fn timed<T>(&mut self, phase: Phase, work: impl FnOnce(&mut Self) -> T) -> T {
        let start = std::time::Instant::now();
        let done = work(self);
        self.phases.since(phase, start);
        done
    }

    /// Takes what counts in a folder that Git named.
    pub(super) fn ignored_folder(&mut self, path: &str) -> Result<(), Stop> {
        if self.output(path) {
            return Ok(());
        }
        let at = Path::new(path);
        // A native build's own generated files are accounted for by the
        // build facts. Do not traverse or observe its private state.
        if self.globs.scoped()
            && !self.wanted.programs
            && !self.globs.below(path)
            && !self.globs.named(path)
            && cargo_builds_in(&self.look.root.join(path))
        {
            return Ok(());
        }
        match self.take(path, Take::Named, true) {
            Some(take) => {
                // Git lists a link as a file, so a folder entry that is a link leads to a folder.
                if is_link(&self.look.root.join(path)) {
                    self.folder_links.insert(path.to_owned());
                }
                self.folder(path.to_owned(), take)
            }
            None => {
                self.unwatched.push(at.to_owned());
                self.omit(path)
            }
        }?;
        // Nested aliases are charged by their parent's listing. A root
        // returned directly by Git has no parent listing in this walk.
        if self.folder_links.contains(path) {
            self.count(path)?;
        }
        Ok(())
    }

    /// Git lists ignored files individually beside tracked source. A file
    /// kept from that listing costs the same as one found by our own walk.
    pub(super) fn loose(&mut self, path: &str) -> Result<bool, Stop> {
        let folder = path.rsplit_once('/').map_or(".", |(parent, _)| parent);
        self.check_time(folder)?;
        let kept = self.look.exclude.keeps(path.as_ref(), false);
        if self.globs.file(path) || kept {
            let named = kept || self.globs.named(path);
            if named || !noise(path, is_link(&self.look.root.join(path))) {
                if named || self.wanted.seen.takes(path) {
                    self.count(folder)?;
                    return Ok(true);
                }
                self.unwatched.push(path.into());
            }
        }
        // An omitted link can still supply a key entry.
        let before = self.kept();
        self.omit(path)?;
        if self.kept() != before {
            self.count(folder)?;
        }
        Ok(false)
    }

    /// Takes a folder that holds no file and that Git does not ignore.
    pub(super) fn empty_folder(&mut self, path: &str) -> Result<(), Stop> {
        self.check_time(path)?;
        let take = self.take(path, Take::Named, true);
        let takes = take.is_some_and(|take| take != Take::Named);
        let out = self.output(path);
        if takes && !out && self.globs.folder(path) {
            self.count(path)?;
            self.counted.push(path.to_owned());
        }
        Ok(())
    }

    /// Takes every file below `path`, such as code that a tool generated into a package folder.
    pub(super) fn whole_folder(&mut self, path: String) -> Result<(), Stop> {
        self.folder(path, Take::Whole)
    }

    fn folder(&mut self, top: String, take: Take) -> Result<(), Stop> {
        self.folders.push(Folder {
            path: top.clone(),
            ..Folder::default()
        });
        let mut next = vec![(top, take, false)];
        loop {
            let (path, take, proved) = if let Some((path, take, proved)) = next.pop() {
                let whole = self.generated.remove(&path);
                (path, if whole { Take::Whole } else { take }, proved)
            } else if let Some(path) = self.generated.pop_first() {
                (path, Take::Whole, false)
            } else {
                break;
            };
            self.check_time(&path)?;
            self.visit(&path, (take, proved), &mut next)?;
        }
        // An explicit read can already have supplied a listing. Only the
        // remaining profiles need a separate look for programs.
        while let Some((path, kind)) = self.programs.pop_first() {
            self.list(&path, Some(kind), None)?;
        }
        Ok(())
    }

    /// How much counts at `path`, below a folder of which `above` counts. `None` for nothing.
    fn take(&self, path: &str, above: Take, dir: bool) -> Option<Take> {
        let decision = self.look.exclude.decide(path.as_ref(), dir);
        let out = decision == IgnoreDecision::Skipped;
        let globs = self.globs(path);
        Some(match above {
            _ if decision == IgnoreDecision::Kept || globs.named(path) => Take::Whole,
            Take::Whole | Take::Seen if !out => above,
            _ if self.wanted.seen.takes(path) && !out => Take::Seen,
            _ if self.wanted.seen.below(path)
                || globs.below(path)
                || self.look.exclude.may_keep_below(path.as_ref()) =>
            {
                Take::Named
            }
            _ => return None,
        })
    }

    /// Takes what counts of the folder at `path`, whose output proof already found none when
    /// `proved`.
    fn visit(
        &mut self,
        path: &str,
        (take, proved): (Take, bool),
        next: &mut Vec<Queued>,
    ) -> Result<(), Stop> {
        if !proved && self.output(path) {
            return Ok(());
        }
        if self.wanted.opens.is_none()
            && self.folder_links.contains(path)
            && !self.chains.contains_key(path)
            && self.globs(path).declared(path, true)
        {
            self.trace_folder(path)?;
        }
        let by_name = known(name(path));
        let restore = self.look.exclude.may_keep_below(path.as_ref());
        let traverse = restore || self.globs(path).folder(path);
        if take != Take::Whole && !traverse && !self.installed_or_built(path) {
            return self.omit_visited(path);
        }
        // A broad read still uses installation records for dependencies.
        // Only a direct mention of the store asks for individual files.
        let spelled = restore
            || self.globs(path).spells(path)
            || by_name != Some(Kind::Node) && self.globs(path).opens_store(path);
        // Only a link reaches here with a cache's name, because a folder with one is an output.
        if by_name == Some(Kind::Cache) && !spelled {
            return self.omit_visited(path);
        }
        let (children, kind) = match by_name {
            Some(kind) if !spelled => (Vec::new(), kind),
            _ => {
                let programs = self.programs.remove(path);
                let mut children = Vec::new();
                self.list(path, programs, Some(&mut children))?;
                let kind = by_name.map_or_else(|| self.kind(path, &children), Ok)?;
                (children, kind)
            }
        };
        if by_name.is_none() && kind == Kind::Cache && !self.lifted(path, true, Proof::Tagged) {
            return Ok(());
        }
        if kind != Kind::Files {
            if take != Take::Named {
                self.known(kind, path, take, &children)?;
            }
            if !spelled {
                return Ok(());
            }
            self.open_store(path)?;
        }
        // A folder of a known kind that the config spells out counts as far as it is named.
        let take = match kind {
            Kind::Files => take,
            _ if self.globs(path).named(path) || self.look.exclude.keeps(path.as_ref(), true) => {
                Take::Whole
            }
            _ => Take::Named,
        };
        // A folder that holds only CTest's notes is as one whose folders are all caches.
        let note = |child: &Child| self.outputs.is_note(&Path::new(path).join(&child.name));
        let holds_a_file = (children.iter()).any(|child| !child.folder && !note(child));
        if take != Take::Named && (holds_a_file || children.is_empty()) {
            // A retained alias and its directory represent one entry.
            if !self.folder_links.contains(path) {
                self.count(path)?;
            }
            self.counted.push(path.to_owned());
        }
        self.children(path, take, children, next)
    }

    /// Leaves out a folder that [`Self::visit`] found to be no output.
    fn omit_visited(&mut self, path: &str) -> Result<(), Stop> {
        if !self.globs.scoped() {
            return Ok(());
        }
        self.leave_out(path)
    }

    /// Whether the one answer says that `path` is an output that no read of the config lifts. A
    /// read that spells the folder out lifts a name or a tag, and one that names an
    /// excluded folder lifts that. Nothing lifts what a step writes.
    pub(super) fn output(&self, path: &str) -> bool {
        self.proof(path, true).is_some()
    }

    /// Whether `proof` says that `path` is an output. What a step makes stays out of the key, and
    /// the watch sees whether a test reads it. A folder of which a step makes everything stands for
    /// all that lies in it, because there may be very many. A host that has no watch asks of each
    /// name whether a glob matches it, so it gets them all.
    pub(super) fn left_to_watch(&mut self, path: &str, proof: Option<Proof>) -> bool {
        if proof == Some(Proof::Made) && self.globs.scoped() {
            let folder = path.rsplit_once('/').map(|(folder, _)| Path::new(folder));
            let last = self.uncovered.last();
            if folder.is_none_or(|folder| last.is_none_or(|last| last != folder)) {
                let whole = folder
                    .filter(|folder| cfg!(target_os = "linux") && self.outputs.makes_all(folder));
                self.uncovered.push(whole.unwrap_or(path.as_ref()).into());
            }
        }
        proof.is_some()
    }

    pub(super) fn proof(&self, path: &str, dir: bool) -> Option<Proof> {
        #[cfg(test)]
        crate::files::tests::proved(path);
        let proof = if dir && self.look.exclude.skips(path.as_ref(), true) {
            Proof::Excluded
        } else {
            self.outputs.ignored_last(Path::new(path), dir)?
        };
        // A link leads elsewhere, so its name says nothing of the folder it leads to: that
        // folder's own files decide, as they did before names made outputs.
        let by_text = matches!(proof, Proof::Cache | Proof::Made);
        if by_text && is_link(&self.look.root.join(path)) || self.lifted(path, dir, proof) {
            return None;
        }
        Some(proof)
    }

    fn lifted(&self, path: &str, dir: bool, proof: Proof) -> bool {
        let globs = self.globs(path);
        match proof {
            Proof::Made => false,
            Proof::Excluded => globs.lifts(path, dir, &self.look.exclude),
            Proof::Cache => {
                globs.opens_cache(path) || self.look.exclude.may_keep_below(path.as_ref())
            }
            Proof::Tool | Proof::Tagged | Proof::Note => {
                globs.spells(path)
                    || globs.named(path)
                    || self.look.exclude.may_keep_below(path.as_ref())
            }
        }
    }

    /// Package records and Cargo programs still count when their folders do not.
    fn installed_or_built(&self, path: &str) -> bool {
        let folder = self.look.root.join(path);
        match name(path) {
            "node_modules" => self.wanted.node,
            "vendor" if self.wanted.vendor => VENDOR.iter().any(|file| folder.join(file).is_file()),
            _ => {
                self.wanted.python && folder.join("pyvenv.cfg").is_file()
                    || self.wanted.programs && cargo_builds_in(&folder)
            }
        }
    }

    /// Takes the files that count of a folder of no known kind, and its folders for later.
    fn children(
        &mut self,
        path: &str,
        take: Take,
        children: Vec<Child>,
        next: &mut Vec<Queued>,
    ) -> Result<(), Stop> {
        self.timed(Phase::Children, |walk| {
            walk.take_children(path, take, children, next)
        })
    }

    fn take_children(
        &mut self,
        path: &str,
        take: Take,
        children: Vec<Child>,
        next: &mut Vec<Queued>,
    ) -> Result<(), Stop> {
        for child in children {
            self.check_time(path)?;
            let at = format!("{path}/{}", child.name);
            // A link can supply both an alias and a file stamp. A program
            // was already charged when the profile was listed.
            let before = self.kept();
            let program = child.program;
            self.child(at, take, child, next)?;
            if !program && self.kept() != before {
                self.count(path)?;
            }
        }
        Ok(())
    }

    fn kept(&self) -> usize {
        let files = self.folders.last().map_or(0, |folder| folder.files.len());
        files + self.folder_links.len() + self.chains.len()
    }

    fn child(
        &mut self,
        at: String,
        take: Take,
        child: Child,
        next: &mut Vec<Queued>,
    ) -> Result<(), Stop> {
        // A link counts by its text where a tool's root or a cache's name leaves it out, because
        // it may lead elsewhere while neither folder changes. Nobody reads an excluded one.
        let proof = self.proof(&at, child.folder);
        let named = !matches!(proof, None | Some(Proof::Excluded | Proof::Made));
        if child.folder_link && (named || self.take(&at, take, child.folder).is_some()) {
            self.folder_links.insert(at.clone());
        }
        if self.left_to_watch(&at, proof) {
            return Ok(());
        }
        let Some(take) = self.take(&at, take, child.folder) else {
            return self.omit_listed(&at, child.folder);
        };
        if child.folder {
            self.check_buffer(&at, next.len() + 1)?;
            next.push((at, take, true));
        } else if take == Take::Whole
            || take == Take::Seen && self.globs(&at).file(&at) && !noise(&at, child.link)
        {
            if !child.program {
                self.add(at, child.size);
            }
        } else {
            self.omit_listed(&at, child.folder)?;
        }
        Ok(())
    }

    /// What counts of a folder of a known kind.
    fn known(
        &mut self,
        kind: Kind,
        path: &str,
        take: Take,
        children: &[Child],
    ) -> Result<(), Stop> {
        let whole = take == Take::Whole;
        match kind {
            Kind::Files => {}
            Kind::Cache => {}
            Kind::Cargo if whole || self.wanted.programs => self.programs(path, children)?,
            Kind::Cargo => {}
            Kind::Node if whole || self.wanted.node => {
                let none = BTreeSet::new();
                let generated = self.timed(Phase::NodePackages, |walk| {
                    node::installed(walk.look, path, &none, &mut walk.packages, whole)
                })?;
                self.check_buffer(path, self.generated.len() + generated.len())?;
                self.generated.extend(generated);
                self.installed.push(path.to_owned());
            }
            Kind::Python if whole || self.wanted.python => {
                self.timed(Phase::Python, |walk| {
                    python::environment(walk.look, Path::new(path), &mut walk.packages)
                })?;
                self.installed.push(path.to_owned());
            }
            Kind::Vendor => {
                for marker in VENDOR {
                    self.packages.bytes(self.look, format!("{path}/{marker}"))?;
                }
            }
            Kind::Worktree | Kind::Node | Kind::Python => {
                self.unwatched.push(PathBuf::from(path));
            }
        }
        Ok(())
    }

    fn add(&mut self, path: String, size: u64) {
        let folder = self.folders.last_mut().expect("a folder is walked");
        folder.files.push(path);
        folder.bytes += size;
    }
}

/// Files that Go and Composer leave in `vendor`.
const VENDOR: &[&str] = &["modules.txt", "composer/installed.json"];

/// Why an ignored folder means a fresh run, with the line that leaves it out.
pub(super) fn too_much(
    rules: &fastgate_workspace::config::FastIgnore,
    folder: &str,
    what: &str,
) -> Stop {
    if folder == "." {
        return refused(folder, what);
    }
    match rules.hint(Path::new(folder)) {
        Some(hint) => refused(folder, &format!("{what}. {hint}")),
        None => refused(folder, what),
    }
}

/// Whether `path` is a link.
fn is_link(path: &Path) -> bool {
    #[cfg(test)]
    crate::files::tests::read_on_disk(crate::files::tests::OnDisk::Link, path);
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_symlink())
}
