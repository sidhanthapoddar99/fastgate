//! What a record may hold, the same on every system: a recorder says what a program found, listed
//! and wrote at each path, and this says what of it the record keeps, or why it cannot hold it.

use crate::{Opened, Scope, Seen};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

/// Why a record cannot hold what a program does.
pub(crate) type Doubt = String;

/// The most paths one record holds. A program that opens more is not worth the record.
const MOST: usize = 8192;

#[derive(Default)]
pub(crate) struct Rules {
    pub(crate) opened: Opened,
    root: PathBuf,
    shared: Vec<PathBuf>,
    own: PathBuf,
    /// What the program made itself, and the folder that the run made for it.
    made: HashSet<PathBuf>,
}

impl Rules {
    pub(crate) fn new(scope: Scope) -> Self {
        Self {
            opened: Opened::default(),
            root: scope.root,
            shared: scope.shared,
            made: [scope.own.clone()].into(),
            own: scope.own,
        }
    }

    /// The checkout.
    #[cfg(target_os = "linux")]
    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    /// Whether the record is unsure already, so nothing more is worth a look.
    pub(crate) fn is_unsure(&self) -> bool {
        self.opened.unsure.is_some()
    }

    /// Takes in how one step ended. The first doubt is the one that the record keeps.
    pub(crate) fn add(&mut self, done: Result<(), Doubt>) {
        if let Err(why) = done {
            self.opened.doubt(why);
        } else if self.opened.seen.len() > MOST {
            self.opened
                .doubt(format!("it opens more than {MOST} files"));
        }
    }

    /// The program asks what is at `path`, or reads it, and finds something there or nothing. A
    /// path that was there and then was not is kept as both, and no later state is both.
    pub(crate) fn finds(&mut self, path: String, there: bool) -> Result<(), Doubt> {
        if self.owns(Path::new(&path)) {
            return Ok(());
        }
        self.opened.seen.insert(match there {
            false => Seen::Missing(path),
            true if self.among_all(&path, false)? => return Ok(()),
            true => Seen::There(path),
        });
        Ok(())
    }

    /// The program can list the names in the folder at `path`.
    pub(crate) fn lists(&mut self, path: String) -> Result<(), Doubt> {
        if self.owns(Path::new(&path)) {
            return Ok(());
        }
        self.among_all(&path, true)?;
        self.opened.seen.insert(Seen::Names(path));
        Ok(())
    }

    /// Whether `path` is a folder that the run made for all its programs. What another program left
    /// there can be a copy of a file that this one then does not open, so it is a doubt.
    fn among_all(&self, path: &str, lists: bool) -> Result<bool, Doubt> {
        let at = Path::new(path);
        if !self.shared.iter().any(|shared| at.starts_with(shared)) {
            return Ok(false);
        }
        let made = self.own.starts_with(at) || self.shared.iter().any(|shared| shared == at);
        (made && !lists)
            .then_some(true)
            .ok_or_else(|| format!("it reads what another test left in `{path}`"))
    }

    /// The program writes at `path`, where something was or nothing. What it makes itself outside
    /// the checkout is its own from then on. Anything else it leaves for others, and the next run may
    /// not repeat it.
    pub(crate) fn writes(&mut self, path: &str, there: bool) -> Result<(), Doubt> {
        let at = Path::new(path);
        if self.owns(at) {
            return Ok(());
        }
        let root = at.starts_with(&self.root) || real(at).starts_with(&self.root);
        if root {
            let shown = at.strip_prefix(&self.root).unwrap_or(at).display();
            return Err(format!("it writes `{shown}` in the checkout"));
        }
        if there {
            return Err(format!("it writes `{path}`, which it did not make"));
        }
        self.made.insert(at.into());
        Ok(())
    }

    /// Whether `path` lies in what the program made. A path that goes up again may lead out of it.
    pub(crate) fn owns(&self, path: &Path) -> bool {
        let plain = !path.as_os_str().to_string_lossy().contains("..");
        plain && path.ancestors().any(|folder| self.made.contains(folder))
    }
}

/// `path` with the links on the way to its folder followed, as far as there are folders.
fn real(path: &Path) -> PathBuf {
    let mut folders = path.ancestors().skip(1);
    folders
        .find_map(|folder| fs::canonicalize(folder).ok())
        .unwrap_or_else(|| path.into())
}
