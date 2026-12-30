//! What the code itself says where the config is silent: the folders that hold a language's own
//! project file, the packages in them, and the tools that they use. No program is started.
//!
//! What is found here ends up in the settings of a check, and those count for its pass.

mod cargo;
mod globs;
mod names;
mod roots;
mod suffix;
mod tools;
mod typescript;

pub(crate) use globs::{Base, Globs};
pub(crate) use names::{Unread, pytest_words};
pub(crate) use roots::{marks_project, own_folder};
pub(crate) use tools::{Brings, is_test, package, project_name};
pub(crate) use typescript::USUAL as TSCONFIG;

use fastgate_base::parallel::ordered;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// As many folders are listed in the time that a thread takes to start.
const FOLDERS_FOR_A_THREAD: usize = 12;
/// As many files are read and parsed in the time that a thread takes to start.
const TABLES_FOR_A_THREAD: usize = 4;
const MOST_THREADS: usize = 8;

/// Paths that several questions share.
type Names = Arc<[String]>;

/// The files below the project's main folder, each read once. Every path here starts there.
pub(crate) struct Facts<'a> {
    root: &'a Path,
    seen: RefCell<Seen>,
    tables: RefCell<HashMap<String, Option<Arc<toml::Table>>>>,
    objects: RefCell<HashMap<String, Option<Arc<serde_json::Value>>>>,
    packages: RefCell<HashMap<String, Arc<Vec<Package>>>>,
    /// The files at the head of a glob, by its folder and depth.
    below: RefCell<HashMap<(String, usize), Names>>,
    /// By the test tool and the folder.
    names: RefCell<HashMap<(&'static str, String), Arc<names::Names>>>,
}

/// Everything that a load looked at in the code.
#[derive(Debug, Clone, Default)]
pub(crate) struct Seen {
    root: PathBuf,
    /// A file's text, or `None` for one that is not there or holds no text.
    texts: HashMap<String, Option<Arc<str>>>,
    files: HashMap<String, bool>,
    folders: HashMap<String, Arc<Listing>>,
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
            seen: RefCell::new(Seen {
                root: root.to_owned(),
                ..Seen::default()
            }),
            tables: RefCell::default(),
            objects: RefCell::default(),
            packages: RefCell::default(),
            below: RefCell::default(),
            names: RefCell::default(),
        }
    }

    /// What the load looked at, to look again later.
    pub(crate) fn into_seen(self) -> Seen {
        self.seen.into_inner()
    }

    /// A file's text, or `None` when there is none to read.
    fn text(&self, path: &str) -> Option<Arc<str>> {
        let text = || read(&self.root.join(path));
        let mut seen = self.seen.borrow_mut();
        known(&mut seen.texts, path, text)
    }

    pub(crate) fn is_file(&self, path: &str) -> bool {
        let mut seen = self.seen.borrow_mut();
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        // Most questions are for a file that is not there, and the folder's listing says so.
        let listed = seen.folders.get(folder);
        if listed.is_some_and(|held| !held.has(name)) {
            return false;
        }
        let there = || self.root.join(path).is_file();
        known(&mut seen.files, path, there)
    }

    /// Whether something of the project lies in the folder `path`.
    pub(crate) fn holds_any(&self, path: &str) -> bool {
        let held = self.listing(path);
        !held.files.is_empty() || !held.folders.is_empty()
    }

    fn listing(&self, folder: &str) -> Arc<Listing> {
        let listing = || Arc::new(list(&self.root.join(folder)));
        known(&mut self.seen.borrow_mut().folders, folder, listing)
    }

    /// Lists these folders, several at once where they are many. Each one is a few calls to the
    /// system, and a large project has a thousand.
    fn list_all(&self, folders: &[String]) {
        let mut seen = self.seen.borrow_mut();
        let new = folders
            .iter()
            .filter(|folder| !seen.folders.contains_key(*folder));
        let new: Vec<&String> = new.collect();
        let threads = new.len().div_ceil(FOLDERS_FOR_A_THREAD).min(MOST_THREADS);
        let listings = ordered(&new, threads, |folder| list(&self.root.join(folder)));
        for (folder, listing) in new.into_iter().zip(listings) {
            if let Some(listing) = listing {
                seen.folders.insert(folder.clone(), Arc::new(listing));
            }
        }
    }

    fn toml(&self, path: &str) -> Option<Arc<toml::Table>> {
        let table = || table(&self.text(path)?);
        known(&mut self.tables.borrow_mut(), path, table)
    }

    /// Reads and parses these files, several at once where they are many. A Cargo workspace can have
    /// hundreds of manifests.
    fn read_tables(&self, paths: &[String]) {
        let (mut seen, mut tables) = (self.seen.borrow_mut(), self.tables.borrow_mut());
        let new = paths.iter().filter(|path| !seen.texts.contains_key(*path));
        let new: Vec<&String> = new.collect();
        let threads = new.len().div_ceil(TABLES_FOR_A_THREAD).min(MOST_THREADS);
        let held = ordered(&new, threads, |path| {
            let text = read(&self.root.join(path));
            let table = text.as_deref().and_then(table);
            (text, table)
        });
        for (path, held) in new.into_iter().zip(held) {
            if let Some((text, table)) = held {
                seen.texts.insert(path.clone(), text);
                tables.insert(path.clone(), table);
            }
        }
    }

    fn json(&self, path: &str) -> Option<Arc<serde_json::Value>> {
        let object = || serde_json::from_str(&self.text(path)?).ok().map(Arc::new);
        known(&mut self.objects.borrow_mut(), path, object)
    }
}

/// What `held` has for `path`, found once.
fn known<T: Clone>(held: &mut HashMap<String, T>, path: &str, find: impl FnOnce() -> T) -> T {
    if let Some(known) = held.get(path) {
        return known.clone();
    }
    let found = find();
    held.insert(path.to_owned(), found.clone());
    found
}

impl Seen {
    /// Whether a load would find the same in the code now.
    pub(crate) fn unchanged(&self) -> bool {
        let at = |path: &String| self.root.join(path);
        self.texts
            .iter()
            .all(|(path, text)| read(&at(path)) == *text)
            && self
                .files
                .iter()
                .all(|(path, there)| at(path).is_file() == *there)
            && self
                .folders
                .iter()
                .all(|(path, held)| list(&at(path)) == **held)
    }
}

impl Listing {
    fn has(&self, name: &str) -> bool {
        let same = |held: &String| held.as_str().cmp(name);
        self.files.binary_search_by(same).is_ok()
    }
}

fn table(text: &str) -> Option<Arc<toml::Table>> {
    text.parse().ok().map(Arc::new)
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
