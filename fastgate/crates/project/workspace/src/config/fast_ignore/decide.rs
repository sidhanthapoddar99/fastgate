//! What the rules say of one path. A folder is decided once, and all that lies in it starts from
//! that answer, because a checkout has many files in each folder and asks for each of them.
use super::{FastIgnore, Rules};
use ignore::gitignore::Gitignore;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};

/// The folders that were asked for, relative to the folder of the project.
pub(super) type Folders = RwLock<HashMap<PathBuf, Arc<Folder>>>;

/// What the rules say of a folder, and what they need to answer for a path in it.
#[derive(Debug, Default)]
pub(super) struct Folder {
    /// Whether an exception keeps the folder. Nothing in it counts where a rule leaves it out.
    keeps: Option<bool>,
    /// The rule files that apply in the folder, the nearest first, each with its own folder.
    files: Vec<(PathBuf, Arc<Gitignore>)>,
}

impl FastIgnore {
    /// Whether an exception keeps `path` or a rule leaves it out, itself or with a folder above it.
    pub(super) fn decision(&self, path: &Path, dir: bool) -> Option<bool> {
        if self.is_empty() {
            return None;
        }
        let local = path.strip_prefix(&self.prefix).ok()?;
        self.rules.folder(local.parent()?).decision(local, dir)
    }
}

impl Rules {
    fn folder(&self, path: &Path) -> Arc<Folder> {
        let known = self.decided.read().unwrap_or_else(PoisonError::into_inner);
        if let Some(known) = known.get(path) {
            return Arc::clone(known);
        }
        drop(known);
        #[cfg(test)]
        super::tests::DECIDED.set(super::tests::DECIDED.get() + 1);
        let mut folder = Folder::default();
        if let Some(above) = path.parent() {
            let above = self.folder(above);
            folder.keeps = above.decision(path, true);
            folder.files.clone_from(&above.files);
        }
        if let Some(own) = self.folders.get(path) {
            folder.files.insert(0, (path.to_owned(), Arc::clone(own)));
        }
        let folder = Arc::new(folder);
        let mut decided = self.decided.write().unwrap_or_else(PoisonError::into_inner);
        decided.insert(path.to_owned(), Arc::clone(&folder));
        folder
    }
}

impl Folder {
    /// What the rules say of `path`, which lies directly in this folder.
    fn decision(&self, path: &Path, dir: bool) -> Option<bool> {
        if self.keeps == Some(false) {
            return self.keeps;
        }
        let own = self.files.iter().find_map(|(base, rules)| {
            let found = rules.matched(path.strip_prefix(base).ok()?, dir);
            (!found.is_none()).then(|| found.is_whitelist())
        });
        own.or(self.keeps)
    }
}
