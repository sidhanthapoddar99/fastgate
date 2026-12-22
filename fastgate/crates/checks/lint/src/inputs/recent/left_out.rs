//! What a scan passes by when it lists a folder: what the project's rules name, and Cargo's build
//! folder. Direct inputs and the targets of links still have to be scanned.

use super::{at, safe};
use crate::inputs::follow::Follow;
use fastgate_base::ignored::CARGO_MARKER;
use fastgate_workspace::config::{FastIgnore, IgnoreDecision};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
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
}

/// Cargo's build folders that one scan passed by. A test run beside the check writes there, and no
/// check reads there except a file that its tool names.
#[derive(Debug, Default)]
pub(super) struct Builds(Mutex<BTreeSet<PathBuf>>);

/// The named inputs whose way leads through a build folder that the scan passed by.
#[derive(Debug, Default)]
pub(super) struct Named<'a> {
    pub(super) inputs: Vec<&'a Path>,
    /// Every file, folder and link on their ways that lies in such a folder. Each could be put
    /// aside with the input behind it. The build folder itself is not among them, because the
    /// build changes it.
    pub(super) steps: BTreeSet<PathBuf>,
}

impl LeftOut {
    pub fn new(root: &Path, rules: FastIgnore) -> io::Result<Self> {
        let root = fastgate_base::path::canonical(root)?;
        Ok(Self {
            root,
            rules,
            building: BTreeSet::new(),
        })
    }

    /// Passes by `folders` too, which a tool of this check builds in, while Git ignores them.
    pub fn building_in(mut self, folders: impl IntoIterator<Item = PathBuf>) -> Self {
        self.building.extend(folders);
        self
    }

    /// Whether the scan passes by `path`. A build folder is added to `builds`.
    pub(super) fn leaves_out(&self, path: &Path, is_dir: bool, builds: &Builds) -> bool {
        if self.root.as_os_str().is_empty() {
            return false;
        }
        let Ok(relative) = path.strip_prefix(&self.root) else {
            return false;
        };
        match self.rules.decide(relative, is_dir) {
            IgnoreDecision::Skipped => true,
            IgnoreDecision::Kept => false,
            IgnoreDecision::Unmatched => {
                let build = is_dir && self.is_build(path);
                if build {
                    builds.lock().insert(path.to_owned());
                }
                build
            }
        }
    }

    /// The part of `inputs` that the scan did not see, because it passed by `builds`.
    pub(super) fn named<'a>(&self, inputs: &[&'a Path], builds: &Builds) -> io::Result<Named<'a>> {
        let builds = builds.lock();
        let mut named = Named::default();
        if builds.is_empty() {
            return Ok(named);
        }
        let inside = |path: &Path| {
            let mut above = path.ancestors().skip(1);
            above.any(|folder| builds.contains(folder))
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
        (self.building.contains(folder) || marked())
            && fastgate_workspace::git::ignored_whole(folder).unwrap_or(false)
    }
}

impl Builds {
    fn lock(&self) -> MutexGuard<'_, BTreeSet<PathBuf>> {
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
