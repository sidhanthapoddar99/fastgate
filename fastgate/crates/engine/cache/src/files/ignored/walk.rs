//! The walk over the folders that Git ignores. It stops at a bound, so a folder of a million files
//! costs a moment: its target then runs fresh, and the reason names the folder.

mod kind;

use super::cover::Cover;
use super::glob::Globs;
use super::packages::Packages;
use super::{Wanted, excluded, name, node, noise, python};
use crate::files::Stop;
use crate::files::seen::Look;
use crate::files::stamp::{refused, unreadable};
use crate::outputs::{Outputs, Proof};
use fastgate_workspace::git::Repo;
use kind::{Child, Kind, known, runs};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Above this many entries in all the ignored folders of a checkout, looking at them costs more
/// than a target saves.
const MOST_ENTRIES: usize = 50_000;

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

/// The files that count in one folder that Git ignores.
#[derive(Default)]
pub(super) struct Folder {
    pub(super) path: String,
    pub(super) files: Vec<String>,
    pub(super) bytes: u64,
    /// How many entries the walk met in it, also those that do not count.
    entries: usize,
}

pub(super) struct Walk<'a> {
    look: &'a Look,
    wanted: &'a Wanted,
    globs: &'a Globs,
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
    /// folders is there when they are, and says nothing when all of them are caches.
    pub(super) counted: Vec<String>,
    /// The links to folders that lie where the key looks, whatever the walk makes of them. What
    /// lies behind one counts where it lies, which a key over some folders may not hold.
    pub(super) folder_links: Vec<String>,
    /// Where each link the walk asked about leads, resolved once: `None` when it leads nowhere.
    resolved: BTreeMap<String, Option<PathBuf>>,
    /// The folders the walk listed and what they held.
    pub(super) cover: Cover,
    /// How many entries the walk met in all.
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
            outputs,
            repo,
            folders: Vec::new(),
            packages: Packages::default(),
            installed: Vec::new(),
            unwatched: Vec::new(),
            uncovered: Vec::new(),
            counted: Vec::new(),
            folder_links: Vec::new(),
            resolved: BTreeMap::new(),
            cover: Cover::default(),
            entries: 0,
        }
    }

    /// Watch omissions by their real names. An omitted directory link
    /// counts by its link text and the inputs named by the tool.
    pub(super) fn omit(&mut self, path: &str) -> Result<(), Stop> {
        // An output, an excluded name included, counts for nothing, so nobody watches it either.
        if self.output(path) {
            return Ok(());
        }
        if self.globs.scoped() {
            if is_link(&self.look.root.join(path)) {
                // A directory watch cannot follow an alias. Keep its destination
                // in the key, alongside any inputs the tool names through it.
                if self.look.root.join(path).is_dir() {
                    self.folder_links.push(path.to_owned());
                    self.unwatched.push(path.into());
                    return Ok(());
                }
                return Err(refused(path, "is a link across a test boundary"));
            }
            self.uncovered.push(path.into());
        }
        Ok(())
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
            && self.look.root.join(path).join(".rustc_info.json").is_file()
        {
            return Ok(());
        }
        match self.take(path, Take::Named) {
            Some(take) => {
                // Git lists a link as a file, so a folder entry that is a link leads to a folder.
                if is_link(&self.look.root.join(path)) {
                    self.folder_links.push(path.to_owned());
                }
                self.folder(path.to_owned(), take)
            }
            None => {
                self.unwatched.push(at.to_owned());
                self.omit(path)
            }
        }
    }

    /// Takes a folder that holds no file and that Git does not ignore.
    pub(super) fn empty_folder(&mut self, path: &str) {
        let take = self.take(path, Take::Named);
        let takes = take.is_some_and(|take| take != Take::Named);
        let out = excluded(&self.look.exclude, Path::new(path)) || self.output(path);
        if takes && !out && self.globs.folder(path) {
            self.counted.push(path.to_owned());
        }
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
        let mut next = vec![(top, take)];
        while let Some((path, take)) = next.pop() {
            self.visit(&path, take, &mut next)?;
        }
        Ok(())
    }

    /// How much counts at `path`, below a folder of which `above` counts. `None` for nothing.
    fn take(&self, path: &str, above: Take) -> Option<Take> {
        if self.output(path) {
            return None;
        }
        let out = excluded(&self.look.exclude, name(path).as_ref());
        Some(match above {
            _ if self.globs.named(path) => Take::Whole,
            Take::Whole | Take::Seen if !out => above,
            _ if self.wanted.seen.takes(path) && !out => Take::Seen,
            _ if self.wanted.seen.below(path) || self.globs.below(path) => Take::Named,
            _ => return None,
        })
    }

    fn visit(
        &mut self,
        path: &str,
        take: Take,
        next: &mut Vec<(String, Take)>,
    ) -> Result<(), Stop> {
        if self.output(path) {
            return Ok(());
        }
        let by_name = known(name(path));
        let traverse = self.globs.folder(path);
        if take != Take::Whole && !traverse && !self.installed_or_built(path) {
            return self.omit(path);
        }
        // A broad read still uses installation records for dependencies.
        // Only a direct mention of the store asks for individual files.
        let spelled = self.globs.spells(path)
            || self.globs.scoped() && traverse && by_name != Some(Kind::Node);
        // Only a link reaches here with a cache's name, because a folder with one is an output.
        if by_name == Some(Kind::Cache) && !spelled {
            return self.omit(path);
        }
        let (children, kind) = match by_name {
            Some(kind) if !spelled => (Vec::new(), kind),
            _ => {
                let children = self.list(path)?;
                let kind = by_name.map_or_else(|| self.kind(path, &children), Ok)?;
                (children, kind)
            }
        };
        if by_name.is_none() && kind == Kind::Cache && !self.lifted(path, Proof::Tagged) {
            return Ok(());
        }
        if kind != Kind::Files {
            if take != Take::Named {
                self.known(kind, (path, take), &children, next)?;
            }
            if !spelled {
                return Ok(());
            }
        }
        // A folder of a known kind that the config spells out counts as far as it is named.
        let take = match kind {
            Kind::Files => take,
            _ if self.globs.named(path) => Take::Whole,
            _ => Take::Named,
        };
        let holds_a_file = children.iter().any(|child| !child.folder);
        if take != Take::Named && (holds_a_file || children.is_empty()) {
            self.counted.push(path.to_owned());
        }
        self.children(path, take, children, next)
    }

    /// Whether the one answer says that `path` is an output that no read of the config lifts. A
    /// read that spells the folder out lifts a name or a tag, and a closer name lifts an excluded
    /// one. Nothing lifts what a step writes.
    pub(super) fn output(&self, path: &str) -> bool {
        self.proof(path).is_some()
    }

    fn proof(&self, path: &str) -> Option<Proof> {
        let proof = self.outputs.ignored_last(Path::new(path))?;
        // A link leads elsewhere, so its name says nothing of the folder it leads to: that
        // folder's own files decide, as they did before names made outputs.
        let by_text = matches!(proof, Proof::Cache | Proof::Made);
        if by_text && is_link(&self.look.root.join(path)) || self.lifted(path, proof) {
            return None;
        }
        Some(proof)
    }

    fn lifted(&self, path: &str, proof: Proof) -> bool {
        match proof {
            Proof::Made => false,
            Proof::Excluded => self.globs.lifts(path, &self.look.exclude),
            Proof::Tool | Proof::Tagged | Proof::Cache => {
                self.globs.spells(path) || self.globs.named(path)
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
                    || self.wanted.programs && folder.join(".rustc_info.json").is_file()
            }
        }
    }

    /// Takes the files that count of a folder of no known kind, and its folders for later.
    fn children(
        &mut self,
        path: &str,
        take: Take,
        children: Vec<Child>,
        next: &mut Vec<(String, Take)>,
    ) -> Result<(), Stop> {
        for child in children {
            let at = format!("{path}/{}", child.name);
            // A link counts by its text where a tool's root or a cache's name leaves it out, because
            // it may lead elsewhere while neither folder changes. Nobody reads an excluded one.
            let proof = self.proof(&at);
            let named = !matches!(proof, None | Some(Proof::Excluded | Proof::Made));
            if child.folder_link && (named || self.take(&at, take).is_some()) {
                self.folder_links.push(at.clone());
            }
            if proof.is_some() {
                continue;
            }
            let Some(take) = self.take(&at, take) else {
                self.omit(&at)?;
                continue;
            };
            if child.folder {
                next.push((at, take));
            } else if take == Take::Whole
                || take == Take::Seen && self.globs.file(&at) && !noise(&at, child.link)
            {
                self.add(at, child.size);
            } else {
                self.omit(&at)?;
            }
        }
        Ok(())
    }

    /// What counts of a folder of a known kind.
    fn known(
        &mut self,
        kind: Kind,
        (path, take): (&str, Take),
        children: &[Child],
        next: &mut Vec<(String, Take)>,
    ) -> Result<(), Stop> {
        let whole = take == Take::Whole;
        match kind {
            Kind::Files => {}
            Kind::Cache => {}
            Kind::Cargo if whole || self.wanted.programs => self.programs(path, children)?,
            Kind::Cargo => {}
            Kind::Node if whole || self.wanted.node => {
                let none = BTreeSet::new();
                let generated = node::installed(self.look, path, &none, &mut self.packages, whole)?;
                next.extend(generated.into_iter().map(|path| (path, Take::Whole)));
                self.installed.push(path.to_owned());
            }
            Kind::Python if whole || self.wanted.python => {
                python::environment(self.look, Path::new(path), &mut self.packages)?;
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

    /// The programs that Cargo left for people to start: `target/debug/app`, and the same for each
    /// platform. The rest of its folder only speeds up the next build.
    fn programs(&mut self, path: &str, children: &[Child]) -> Result<(), Stop> {
        let mut folders = Vec::new();
        // Cargo names no profile or platform folder with a leading dot, so such a folder holds none
        // of its programs.
        let cargos = |child: &&Child| child.folder && !child.name.starts_with('.');
        for child in children.iter().filter(cargos) {
            let profile = format!("{path}/{}", child.name);
            // A platform's name has two dashes at least.
            if child.name.matches('-').count() >= 2 {
                let profiles = self.list(&profile)?.into_iter();
                let profiles = profiles.filter(|child| child.folder);
                folders.extend(profiles.map(|child| format!("{profile}/{}", child.name)));
            }
            folders.push(profile);
        }
        for folder in folders {
            for child in self.list(&folder)? {
                if child.program && !child.folder {
                    self.add(format!("{folder}/{}", child.name), child.size);
                }
            }
        }
        Ok(())
    }

    fn add(&mut self, path: String, size: u64) {
        let folder = self.folders.last_mut().expect("a folder is walked");
        folder.files.push(path);
        folder.bytes += size;
    }

    /// The entries of a folder. A link to a folder outside the checkout is a folder here, because
    /// nothing else looks at what it leads to.
    fn list(&mut self, path: &str) -> Result<Vec<Child>, Stop> {
        let failed = |why| unreadable(path, &why);
        let mut children = Vec::new();
        for entry in fs::read_dir(self.look.root.join(path)).map_err(failed)? {
            let entry = entry.map_err(failed)?;
            self.count()?;
            let name = entry.file_name().into_string();
            let name = name.map_err(|_| refused(path, "holds a name that is not UTF-8"))?;
            let kind = entry.file_type().map_err(failed)?;
            if !kind.is_dir() && !kind.is_file() && !kind.is_symlink() {
                continue;
            }
            let meta = entry.metadata().ok();
            let to_folder = || fs::metadata(entry.path()).is_ok_and(|meta| meta.is_dir());
            let folder_link = kind.is_symlink() && to_folder();
            let away = folder_link && self.leads_away(&format!("{path}/{name}"), &name);
            children.push(Child {
                folder: kind.is_dir() || away,
                link: kind.is_symlink(),
                folder_link,
                size: meta.as_ref().map_or(0, fs::Metadata::len),
                program: meta.is_some_and(|meta| runs(&name, &meta)),
                name,
            });
        }
        self.cover.listed(path);
        Ok(children)
    }

    fn leads_away(&mut self, link: &str, name: &str) -> bool {
        let real = self.resolve(link);
        real.is_some_and(|real| known(name).is_some() || !real.starts_with(&self.look.root))
    }

    /// The real path that the link at `link`, relative to the checkout's top, leads to, asked once.
    fn resolve(&mut self, link: &str) -> Option<PathBuf> {
        let root = &self.look.root;
        let ask = || fastgate_base::path::canonical(root.join(link)).ok();
        self.resolved
            .entry(link.to_owned())
            .or_insert_with(ask)
            .clone()
    }

    /// Each link to a folder that lies where the key looks, with the folder of the checkout that it
    /// leads to, both relative to the checkout's top. A link that leads out of the checkout or
    /// nowhere is not among them.
    pub(super) fn linked_folders(&mut self) -> Vec<(PathBuf, PathBuf)> {
        let mut linked = Vec::new();
        for link in self.folder_links.clone() {
            let real = self.resolve(&link);
            let inside = real
                .as_deref()
                .and_then(|real| real.strip_prefix(&self.look.root).ok());
            if let Some(folder) = inside {
                linked.push((PathBuf::from(&link), folder.to_owned()));
            }
        }
        linked
    }

    /// Counts one entry against the bound of the whole walk.
    fn count(&mut self) -> Result<(), Stop> {
        let folder = self.folders.last_mut().expect("a folder is walked");
        folder.entries += 1;
        self.entries += 1;
        let what = match Instant::now() >= self.look.until {
            true => "could not be looked through in time",
            false if self.entries > MOST_ENTRIES => {
                "holds most of more than 50,000 ignored entries"
            }
            false => return Ok(()),
        };
        let largest = self.folders.iter().max_by_key(|folder| folder.entries);
        Err(too_much(&largest.expect("the folder above").path, what))
    }
}

/// Files that Go and Composer leave in `vendor`.
const VENDOR: &[&str] = &["modules.txt", "composer/installed.json"];

/// Why an ignored folder means a fresh run, with the line that leaves it out.
pub(super) fn too_much(folder: &str, what: &str) -> Stop {
    let line = name(folder);
    refused(
        folder,
        &format!("{what}. If no test reads it, add `{line}` to `[cache] exclude`"),
    )
}

/// Whether `path` is a link.
fn is_link(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_symlink())
}
