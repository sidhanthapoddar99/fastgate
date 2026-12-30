//! What a scan passes by when it lists a folder: what the project's rules name, Cargo's build
//! folder, and an ignored folder that was made during the check and holds nothing for its tools. Direct
//! inputs and the targets of links still have to be scanned.

use super::reads::Reads;
use super::stood::Stood;
use super::{at, safe};
use crate::inputs::follow::Follow;
use fastgate_base::ignored::CARGO_MARKER;
use fastgate_workspace::config::{FastIgnore, IgnoreDecision};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

#[derive(Debug, Default, Deserialize, Serialize)]
pub struct LeftOut {
    root: PathBuf,
    rules: FastIgnore,
    /// The folders in the checkout that fastgate has a tool of this check build in, by their real
    /// path. Cargo's own file can be missing there: Cargo writes none when it keeps nothing of what
    /// it learned about the compiler.
    building: BTreeSet<PathBuf>,
    /// `None` when nothing tells an entry that is new from one that stood there.
    stood: Option<Stood>,
    /// What the units of this check read.
    reads: Reads,
}

/// What one scan passed by, though no rule of the project names it. No check reads there except a
/// file that its tool names.
#[derive(Debug, Default)]
pub(super) struct PassedBy(Mutex<Folders>);

#[derive(Debug, Default)]
struct Folders {
    /// Defer this uncertainty until every file and link has been checked.
    touched: Option<PathBuf>,
    /// Cargo's build folders. A test run beside the check writes there.
    builds: BTreeSet<PathBuf>,
    /// The folders that Git ignores and that were made during the check.
    came: BTreeSet<PathBuf>,
    /// How many of these, and of the entries that a rule names, are new in a folder.
    grown: BTreeMap<PathBuf, usize>,
}

/// The named inputs whose way leads through a folder that the scan passed by.
#[derive(Debug, Default)]
pub(super) struct Named<'a> {
    pub(super) inputs: Vec<&'a Path>,
    /// Every file, folder and link on their ways that lies in such a folder. Each could be put
    /// aside with the input behind it. A build folder itself is not among them, because the build
    /// changes it.
    pub(super) steps: BTreeSet<PathBuf>,
}

/// An entry of a folder that a scan lists.
#[derive(Debug, Clone, Copy)]
pub(super) struct Entry<'a> {
    pub(super) path: &'a Path,
    pub(super) is_dir: bool,
    /// Whether its own times lie in the check.
    pub(super) moved: bool,
}

impl LeftOut {
    pub fn new(root: &Path, rules: FastIgnore) -> io::Result<Self> {
        let root = fastgate_base::path::canonical(root)?;
        Ok(Self {
            root,
            rules,
            building: BTreeSet::new(),
            stood: None,
            reads: Reads::default(),
        })
    }

    /// Looks at what stands beside the `tracked` files now, before a tool runs. An ignored folder
    /// that comes later is passed by when it holds nothing that a unit `reads`.
    pub fn standing(mut self, tracked: &[String], threads: usize, reads: Reads) -> Self {
        self.stood = Stood::list(&self.root, tracked, threads);
        self.reads = reads;
        self
    }

    /// Passes by `folders` too, which a tool of this check builds in, while Git ignores them.
    pub fn building_in(mut self, folders: impl IntoIterator<Item = PathBuf>) -> Self {
        self.building.extend(folders);
        self
    }

    /// Whether the scan passes by `entry`, which is then added to `passed`.
    pub(super) fn leaves_out(&self, entry: Entry<'_>, passed: &PassedBy) -> bool {
        if self.root.as_os_str().is_empty() {
            return false;
        }
        let Ok(relative) = entry.path.strip_prefix(&self.root) else {
            return false;
        };
        let new = || entry.moved && self.stood.as_ref().is_some_and(|it| it.lacks(relative));
        let build = match self.rules.decide(relative, entry.is_dir) {
            IgnoreDecision::Kept => return false,
            IgnoreDecision::Skipped => None,
            IgnoreDecision::Unmatched if !entry.is_dir => return false,
            IgnoreDecision::Unmatched if self.is_build(entry.path) => Some(true),
            IgnoreDecision::Unmatched if new() && self.is_nothing(entry.path) => Some(false),
            IgnoreDecision::Unmatched => return false,
        };
        if build.is_some() || entry.moved {
            let mut passed = passed.lock();
            match build {
                Some(true) => passed.builds.insert(entry.path.to_owned()),
                Some(false) => passed.came.insert(entry.path.to_owned()),
                None => false,
            };
            if let Some(folder) = entry.path.parent().filter(|_| new()) {
                *passed.grown.entry(folder.to_owned()).or_default() += 1;
            }
        }
        true
    }

    /// A known addition can explain a change. An unchanged listing cannot: an entry
    /// could have come and gone. Report that only if nothing more specific failed.
    pub(super) fn accounted(
        &self,
        folder: &Path,
        names: &HashSet<PathBuf>,
        passed: &PassedBy,
    ) -> bool {
        let (Some(stood), Ok(relative)) = (&self.stood, folder.strip_prefix(&self.root)) else {
            return false;
        };
        let mut passed = passed.lock();
        let stands = |path: &Path| names.contains(&self.root.join(path));
        if let Some(&new) = passed.grown.get(folder) {
            return stood.grew_by(relative, (new, names.len()), stands);
        }
        let count = names.len() - usize::from(names.contains(&folder.join(".git")));
        let same = stood.grew_by(relative, (0, count), stands);
        if same {
            passed.touched.get_or_insert_with(|| folder.to_owned());
        }
        same
    }

    /// The part of `inputs` that the scan did not see, because it `passed` by.
    pub(super) fn named<'a>(
        &self,
        inputs: &[&'a Path],
        passed: &PassedBy,
    ) -> io::Result<Named<'a>> {
        let passed = passed.lock();
        let mut named = Named::default();
        if passed.builds.is_empty() && passed.came.is_empty() {
            return Ok(named);
        }
        let inside = |path: &Path| {
            let mut above = path.ancestors().skip(1);
            above.any(|folder| passed.builds.contains(folder))
                || path.ancestors().any(|step| passed.came.contains(step))
        };
        for input in inputs {
            // The scan listed the checkout, with every link in it. A name from outside can still
            // lead in, such as the checkout's own path through a link.
            if input.starts_with(&self.root) && !inside(input) {
                continue;
            }
            let mut steps = at(input, way(input))?;
            steps.retain(|step| inside(step));
            if !steps.is_empty() {
                named.inputs.push(input);
                named.steps.extend(steps);
            }
        }
        Ok(named)
    }

    /// Whether `folder` is a build folder: a tool of this check builds there or Cargo's own file is
    /// in it, and Git ignores all of it. Without a clear answer from Git it is scanned.
    fn is_build(&self, folder: &Path) -> bool {
        let marked = || {
            let marker = folder.join(CARGO_MARKER).symlink_metadata();
            marker.is_ok_and(|meta| meta.is_file())
        };
        (self.building.contains(folder) || marked()) && ignored(folder)
    }

    /// Whether Git ignores all of `folder` and no unit of this check can read anything there.
    fn is_nothing(&self, folder: &Path) -> bool {
        !self.reads.in_folder(folder) && ignored(folder)
    }
}

fn ignored(folder: &Path) -> bool {
    fastgate_workspace::git::ignored_whole(folder).unwrap_or(false)
}

impl PassedBy {
    pub(super) fn finish(&self, fifo: bool) -> io::Result<bool> {
        if let Some(path) = self.lock().touched.take() {
            let why = super::changed("a folder changed during the check");
            let retry = true;
            let error = super::At { path, why, retry };
            return Err(io::Error::new(error.why.kind(), error));
        }
        Ok(fifo)
    }

    fn lock(&self) -> MutexGuard<'_, Folders> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Every step on the way to `input`, through each link. It ends early at a name that is missing,
/// because a tool also names what it looked for and did not find.
fn way(input: &Path) -> io::Result<Vec<PathBuf>> {
    safe(input)?;
    let mut steps = Vec::new();
    let mut way = Follow::new(input)?;
    while let Some(step) = way.step().map(Path::to_owned) {
        let meta = match step.symlink_metadata() {
            Err(why) if why.kind() == io::ErrorKind::NotFound => break,
            meta => at(&step, meta)?,
        };
        if meta.is_symlink() {
            way.through(at(&step, step.read_link())?)?;
        }
        steps.push(step);
    }
    Ok(steps)
}
