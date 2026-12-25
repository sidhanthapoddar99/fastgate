//! The store of a project's passes that takes no new file.

use super::Project;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

/// The folder of the project's passes.
pub(super) fn store(project: &Project) -> PathBuf {
    let cache = project.sample.home.path().join("fastgate/cache");
    let first = fs::read_dir(cache).expect("a cache").next();
    let passes = first.expect("a project").expect("an entry").path();
    let store = passes.join("results/ordinary-v2");
    assert!(store.is_dir(), "{store:?}");
    store
}

/// The folder of the passes, and what is in it, that takes no new file until this is dropped.
pub(super) struct Shut(pub(super) Vec<PathBuf>);

impl Shut {
    pub(super) fn new(project: &Project, names: &[&str]) -> Self {
        let store = store(project);
        let shut = Self(names.iter().map(|name| store.join(name)).collect());
        shut.set(0o500);
        shut
    }

    fn set(&self, mode: u32) {
        for folder in &self.0 {
            fs::set_permissions(folder, fs::Permissions::from_mode(mode)).expect("set");
        }
    }
}

impl Drop for Shut {
    fn drop(&mut self) {
        self.set(0o700);
    }
}
