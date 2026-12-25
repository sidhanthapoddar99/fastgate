//! What the code itself says where the config is silent: the folders that hold a language's own
//! project file, the packages in them, and the tools that they use. No program is started.
//!
//! What is found here ends up in the settings of a check, and those count for its pass.

mod cargo;
mod globs;
mod roots;
mod tools;

pub(crate) use globs::Globs;
pub(crate) use tools::{Brings, is_test};

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The files below the project's main folder, each read once.
pub(crate) struct Facts<'a> {
    root: &'a Path,
    seen: RefCell<Seen>,
    packages: RefCell<BTreeMap<String, Arc<Vec<Package>>>>,
}

/// Everything that a load looked at in the code.
#[derive(Debug, Clone, Default)]
pub(crate) struct Seen {
    /// A file's text, or `None` for one that is not there or holds no text.
    texts: BTreeMap<PathBuf, Option<Arc<str>>>,
    files: BTreeMap<PathBuf, bool>,
    folders: BTreeMap<PathBuf, Arc<Listing>>,
}

/// What a folder holds, without what is never the project's own code.
#[derive(Debug, Default, PartialEq, Eq)]
struct Listing {
    files: Vec<String>,
    folders: Vec<String>,
}

/// One package of a Cargo workspace.
struct Package {
    name: String,
    /// Its folder, from the main folder.
    folder: String,
}

impl<'a> Facts<'a> {
    pub(crate) fn new(root: &'a Path) -> Self {
        Self {
            root,
            seen: RefCell::default(),
            packages: RefCell::default(),
        }
    }

    /// What the load looked at, to look again later.
    pub(crate) fn into_seen(self) -> Seen {
        self.seen.into_inner()
    }

    /// A file's text, or `None` when there is none to read.
    fn text(&self, path: &str) -> Option<Arc<str>> {
        let path = self.root.join(path);
        if let Some(known) = self.seen.borrow().texts.get(&path) {
            return known.clone();
        }
        let text = read(&path);
        let mut seen = self.seen.borrow_mut();
        seen.texts.insert(path, text.clone());
        text
    }

    pub(crate) fn is_file(&self, path: &str) -> bool {
        let path = self.root.join(path);
        if let Some(known) = self.seen.borrow().files.get(&path) {
            return *known;
        }
        let there = path.is_file();
        self.seen.borrow_mut().files.insert(path, there);
        there
    }

    fn listing(&self, folder: &str) -> Arc<Listing> {
        let path = self.root.join(folder);
        if let Some(known) = self.seen.borrow().folders.get(&path) {
            return Arc::clone(known);
        }
        let listing = Arc::new(list(&path));
        let mut seen = self.seen.borrow_mut();
        seen.folders.insert(path, Arc::clone(&listing));
        listing
    }

    fn toml(&self, path: &str) -> Option<toml::Table> {
        self.text(path)?.parse().ok()
    }

    fn json(&self, path: &str) -> Option<serde_json::Value> {
        serde_json::from_str(&self.text(path)?).ok()
    }
}

impl Seen {
    /// Whether a load would find the same in the code now.
    pub(crate) fn unchanged(&self) -> bool {
        self.texts.iter().all(|(path, text)| read(path) == *text)
            && self
                .files
                .iter()
                .all(|(path, there)| path.is_file() == *there)
            && self.folders.iter().all(|(path, held)| list(path) == **held)
    }
}

fn read(path: &Path) -> Option<Arc<str>> {
    std::fs::read_to_string(path).ok().map(Arc::from)
}

fn list(folder: &Path) -> Listing {
    let mut listing = Listing::default();
    let entries = std::fs::read_dir(folder);
    for entry in entries.into_iter().flatten().flatten() {
        let (Ok(kind), Ok(name)) = (entry.file_type(), entry.file_name().into_string()) else {
            continue;
        };
        if kind.is_dir() && roots::own_folder(&name) {
            listing.folders.push(name);
        } else if !kind.is_dir() {
            listing.files.push(name);
        }
    }
    listing.files.sort_unstable();
    listing.folders.sort_unstable();
    listing
}
