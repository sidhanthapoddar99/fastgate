//! The config of a sample project in the form of `.fastgate/`. A test names the files that it needs:
//!
//! ```ignore
//! let sample = Sample::with_config(&[
//!     ("fastgate.yaml", "checks:\n  case-limit: 45s\n"),
//!     ("boundaries/api.yaml", "language: rust\npaths: [api/**]\ntest: { unit: {} }\n"),
//!     ("recipes/types.yaml", "run: [sh, make-types.sh]\nreads: [api/schema.json]\nwrites: [api/types.rs]\n"),
//!     ("resources/db.yaml", "run: [sh, start-db.sh]\n"),
//!     (".fastignore", "notes/**\n"),
//! ]);
//! ```
//!
//! A test that needs only some check takes `Sample::of_the_examples()`, whose check is `api.unit`.

use super::Sample;
use fastgate_workspace::config::test_project;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

/// The machine that the runs of a project see, by the project's folder.
static MACHINES: LazyLock<Mutex<HashMap<PathBuf, String>>> = LazyLock::new(Mutex::default);


/// Gives the runs in the project `root` this machine, such as `cpu=4 memory=16GiB`, all of it.
fn set_machine(root: &Path, machine: &str) {
    let mut machines = MACHINES.lock().unwrap();
    machines.insert(root.to_owned(), machine.to_owned());
}

/// The machine of the project that has the folder `dir`.
pub(super) fn machine(dir: &Path) -> Option<String> {
    let machines = MACHINES.lock().unwrap();
    dir.ancestors().find_map(|dir| machines.get(dir)).cloned()
}

/// No-op: every fixture home already uses `fastgate.yaml`.
pub(super) fn home_beside(_dir: &Path, _home: &Path) {}
impl Sample {
    /// A sample with these files as its config, which are not committed yet.
    #[track_caller]
    pub(crate) fn with_config(files: &[(&str, &str)]) -> Self {
        let sample = Self::new();
        sample.config(files);
        sample
    }

    /// Writes these files as the whole config, in the place of the one before.
    #[track_caller]
    pub(crate) fn config(&self, files: &[(&str, &str)]) {
        test_project::write(self.dir.path(), files);
    }

    /// Gives the sample's runs this machine, such as `cpu=4 memory=16GiB`, all of it.
    pub(crate) fn machine(&self, machine: &str) {
        set_machine(self.dir.path(), machine);
    }
}
