//! What stands at one path now, in the checkout or anywhere else. A record of what a test opened
//! holds one such answer for each path, so the test can be skipped while every answer is the same.
//!
//! A file that Git lists counts by its content, so the answer holds again after a branch is left
//! and checked out again. Any other file counts by its revision, because nothing has read it.

use super::seen::{Kind, Seen};
use super::stamp::{Stamp, Time, quiet_before, sealed, time};
use super::{Files, scan};
use fastgate_base::fs::file::{is_absent, is_link};
use fastgate_base::hex;
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

/// How far apart two writes are at most when the clock of a file system that counts parts of a
/// second gives both the same time.
const TICK: Duration = Duration::from_millis(20);

/// How long a file that changed since the look may take to read again.
const PATIENCE: Duration = Duration::from_secs(5);

/// What a record of opened files asks about. A path is absolute, or relative to the checkout's top.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Thing {
    /// The file at the path, or that a folder or nothing is there.
    #[serde(rename = "p")]
    Path(String),
    /// The names in the folder at the path.
    #[serde(rename = "n")]
    Names(String),
    /// Every path that Git lists below the folder.
    #[serde(rename = "t")]
    Tree(String),
    /// Every file that an import of this name could find.
    #[serde(rename = "i")]
    Name(String),
}

impl Thing {
    pub fn path(&self) -> &str {
        match self {
            Self::Path(path) | Self::Names(path) | Self::Tree(path) | Self::Name(path) => path,
        }
    }

    /// The thing as a person knows it, with a path from the top of the checkout at `root` when it
    /// lies there.
    pub fn shown(&self, root: &Path) -> String {
        let path = Path::new(self.path());
        let path = path.strip_prefix(root).unwrap_or(path).to_string_lossy();
        match self {
            Self::Path(_) => format!("`{path}`"),
            Self::Names(_) | Self::Tree(_) => format!("the list of files in `{path}/`"),
            Self::Name(_) => format!("the list of files named `{path}`"),
        }
    }
}

/// What stands at a path, as text that two looks can compare.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct State {
    pub text: String,
    /// The last change of what `text` speaks for, when the file system tells.
    changed: Option<Time>,
}

impl State {
    const MISSING: &str = "missing";
    const FOLDER: &str = "folder";

    pub(crate) fn fixed(text: &str) -> Self {
        Self {
            text: text.into(),
            changed: None,
        }
    }

    /// The state of a path where nothing is.
    pub(crate) fn missing() -> Self {
        Self::fixed(Self::MISSING)
    }

    /// The state of a path where a folder is.
    pub(crate) fn folder() -> Self {
        Self::fixed(Self::FOLDER)
    }

    pub fn is_missing(&self) -> bool {
        self.text == Self::MISSING
    }

    /// Whether the state is the one that a process saw that started at `start`.
    pub fn held_at(&self, start: SystemTime) -> bool {
        self.changed.is_none_or(|changed| match changed.1 {
            // A file system that counts whole seconds, or two of them, says less.
            0 => changed < quiet_before(start),
            _ => start
                .checked_sub(TICK)
                .is_some_and(|start| changed < time(start)),
        })
    }
}

impl Files {
    /// What stands at the absolute `path` on the disk now. `None` where nothing can, such as a
    /// link that cannot be read.
    pub(crate) fn path_state(&self, path: &Path) -> Option<State> {
        self.at(path)
    }

    /// The names in the folder at the absolute `path` now. `None` for a folder that cannot be read.
    pub(crate) fn names_state(&self, path: &Path) -> Option<State> {
        names(path)
    }

    fn at(&self, path: &Path) -> Option<State> {
        let Some((meta, stamp)) = Stamp::at(path).ok()? else {
            return Some(State::missing());
        };
        if is_link(&meta) {
            return behind(path, &stamp);
        }
        if meta.is_dir() {
            return Some(State::fixed(State::FOLDER));
        }
        if let Some(seen) = self.listed(path) {
            let run = if seen.executable { "x" } else { "" };
            return Some(State {
                text: format!("c{}{run}", hex::encode(seen.digest)),
                changed: seen.newest(),
            });
        }
        Some(State {
            text: format!("r{}", revision(&stamp)),
            changed: Some(stamp.newest()),
        })
    }

    /// The content of a file that Git lists, read again when the file changed since the look. `None`
    /// for any other, and for one whose name says that it may hold credentials.
    fn listed(&self, path: &Path) -> Option<Seen> {
        let path = fastgate_base::path::slashes(path.strip_prefix(&self.root).ok()?)?;
        let hint = self
            .table
            .at(&path)
            .filter(|seen| seen.kind == Kind::File)?;
        let look = scan::look(&self.root, &self.exclude, Instant::now() + PATIENCE);
        let seen = look.at(&path, Some(&hint)).ok()?;
        (seen.kind == Kind::File).then_some(seen)
    }
}

/// A link counts by its text and by the revision of the file that it leads to.
fn behind(path: &Path, own: &Stamp) -> Option<State> {
    let text = fs::read_link(path).ok()?;
    let (to, changed) = match fs::metadata(path) {
        Err(why) if is_absent(&why) => ("nothing".to_owned(), own.newest()),
        Err(_) => return None,
        Ok(meta) if meta.is_dir() => ("folder".to_owned(), own.newest()),
        Ok(_) => {
            let (_, file) = Stamp::behind(path).ok()??;
            (revision(&file), own.newest().max(file.newest()))
        }
    };
    let digest = sealed(&[text.as_os_str().as_encoded_bytes(), to.as_bytes()]);
    Some(State {
        text: format!("l{}", hex::encode(digest)),
        changed: Some(changed),
    })
}

fn names(path: &Path) -> Option<State> {
    let Some((_, stamp)) = Stamp::behind(path).ok()? else {
        return Some(State::missing());
    };
    let entries = fs::read_dir(path).ok()?;
    let names: io::Result<Vec<(OsString, u8)>> = entries
        .map(|entry| {
            let entry = entry?;
            let kind = entry.file_type()?;
            let kind = u8::from(kind.is_dir()) + 2 * u8::from(kind.is_symlink());
            Ok((entry.file_name(), kind))
        })
        .collect();
    let mut names = names.ok()?;
    names.sort_unstable();
    let parts = names.iter();
    let parts =
        parts.flat_map(|(name, kind)| [name.as_encoded_bytes(), std::slice::from_ref(kind)]);
    let parts: Vec<&[u8]> = parts.collect();
    Some(State {
        text: format!("n{}", hex::encode(sealed(&parts))),
        changed: Some(stamp.newest()),
    })
}

fn revision(stamp: &Stamp) -> String {
    let numbers = stamp.numbers().map(u64::to_le_bytes);
    let parts: Vec<&[u8]> = numbers.iter().map(<[u8; 8]>::as_slice).collect();
    hex::encode(sealed(&parts))
}
