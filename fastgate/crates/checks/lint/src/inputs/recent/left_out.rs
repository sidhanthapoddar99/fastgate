//! What a scan passes by when it lists a folder: what the project's rules name, and Cargo's build
//! folder. Direct inputs and the targets of links still have to be scanned.

use fastgate_base::ignored::CARGO_MARKER;
use fastgate_workspace::config::{FastIgnore, IgnoreDecision};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

#[derive(Debug, Default, Deserialize, Serialize)]
pub struct LeftOut {
    root: PathBuf,
    rules: FastIgnore,
    /// Cargo's build folders that the scan passed by. A test run beside the check writes there, and
    /// no check reads there except a file that its tool names.
    #[serde(skip)]
    builds: Mutex<BTreeSet<PathBuf>>,
}

impl LeftOut {
    pub fn new(root: &Path, rules: FastIgnore) -> io::Result<Self> {
        let root = fastgate_base::path::canonical(root)?;
        Ok(Self {
            root,
            rules,
            builds: Mutex::default(),
        })
    }

    pub(super) fn leaves_out(&self, path: &Path, is_dir: bool) -> bool {
        if self.root.as_os_str().is_empty() {
            return false;
        }
        let Ok(relative) = path.strip_prefix(&self.root) else {
            return false;
        };
        match self.rules.decide(relative, is_dir) {
            IgnoreDecision::Skipped => true,
            IgnoreDecision::Kept => false,
            IgnoreDecision::Unmatched => is_dir && self.is_build(path),
        }
    }

    /// Whether `folder` is Cargo's build folder: Cargo's own file is in it, and Git ignores all of
    /// it. Without a clear answer from Git it is scanned.
    fn is_build(&self, folder: &Path) -> bool {
        let build = folder.join(CARGO_MARKER).is_file()
            && fastgate_workspace::git::ignored_whole(folder).unwrap_or(false);
        if build {
            self.builds().insert(folder.to_owned());
        }
        build
    }

    /// Each of `inputs` that lies in a build folder the scan passed by, with the folders between
    /// them, which could be put aside with the input in them.
    pub(super) fn passed_by(&self, inputs: &[&Path]) -> BTreeSet<PathBuf> {
        let mut found = BTreeSet::new();
        let builds = self.builds();
        if builds.is_empty() {
            return found;
        }
        for input in inputs {
            // A tool can name the checkout through a link, and the scan names its real path.
            let real = match input.starts_with(&self.root) {
                true => input.to_path_buf(),
                false => match fastgate_base::path::canonical(input) {
                    Ok(real) => real,
                    Err(_) => continue,
                },
            };
            for build in builds.iter().filter(|build| real.starts_with(build)) {
                let below = real.ancestors().take_while(|at| *at != build.as_path());
                found.extend(below.map(Path::to_owned));
            }
        }
        found
    }

    fn builds(&self) -> std::sync::MutexGuard<'_, BTreeSet<PathBuf>> {
        self.builds.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
