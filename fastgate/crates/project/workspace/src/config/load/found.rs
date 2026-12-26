//! What a load has read so far: each file's text, and every fault and warning.

use super::ConfigFile;
use super::discover::{present, unreadable};
use crate::config::tree::source::Source;
use crate::config::tree::{Entry, Node, Value};
use fastgate_base::fs::regular::{self, Refused};
use fastgate_diag::Diagnostic;
use std::collections::BTreeMap;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// Faults and warnings found while reading the files. A fault in one file never stops the
/// others from being read, so one pass reports them all.
#[derive(Default)]
pub(super) struct Found {
    pub faults: Vec<Diagnostic>,
    pub warnings: Vec<Diagnostic>,
    pub files: BTreeMap<PathBuf, ConfigFile>,
    /// What each consulted file held: its text, or `None` when it was absent.
    pub contents: BTreeMap<PathBuf, Option<String>>,
    /// Each `.git` the upward walk found absent.
    pub boundaries: Vec<PathBuf>,
    /// Files' text given in place of what the disk holds, present or not, so a writer can load
    /// what it would write before it writes it.
    pub instead: Vec<(PathBuf, String)>,
}

impl Found {
    pub(super) fn report(&mut self, diagnostic: Diagnostic) {
        if diagnostic.severity == fastgate_diag::Severity::Warning {
            self.warnings.push(diagnostic);
        } else {
            self.faults.push(diagnostic);
        }
    }

    /// A load that reads each file's text in `given` in place of the disk's.
    pub(super) fn given_texts(given: Vec<(PathBuf, String)>) -> Self {
        Self {
            instead: given,
            ..Self::default()
        }
    }

    /// The text given in place of `file`, when it is one of the given files.
    fn given(&self, file: &Path) -> Option<&str> {
        let given = self.instead.iter().find(|(path, _)| path == file);
        given.map(|(_, text)| text.as_str())
    }

    /// The files that are given and not on the disk yet.
    pub(super) fn unwritten(&self) -> Vec<PathBuf> {
        let new = self.instead.iter().map(|(file, _)| file);
        new.filter(|file| !file.exists()).cloned().collect()
    }

    pub(super) fn optional_present(&mut self, file: &Path) -> Option<bool> {
        self.files.insert(file.to_owned(), ConfigFile::Optional);
        if self.given(file).is_some() {
            return Some(true);
        }
        let present = self.keep(present(file).map_err(|d| *d))?;
        if !present {
            self.absent(file);
        }
        Some(present)
    }

    /// Records a consulted file that is not there.
    pub(super) fn absent(&mut self, file: &Path) {
        self.contents.insert(file.to_owned(), None);
    }

    /// Reads a consulted file, or takes the text given in its place.
    pub(in crate::config::load) fn read_file(&mut self, file: &Path) -> Option<String> {
        let text = match self.given(file) {
            Some(text) => Ok(text.to_owned()),
            None => read_regular(file),
        };
        let text = self.keep(text.map_err(|e| unreadable(file, &e)))?;
        self.contents.insert(file.to_owned(), Some(text.clone()));
        Some(text)
    }

    /// The value, or `None` with its fault recorded.
    fn keep<T>(&mut self, read: Result<T, Diagnostic>) -> Option<T> {
        read.map_err(|fault| self.faults.push(fault)).ok()
    }
}

/// The lines of `.fastignore` as the project's ignore list, each glob with the place of its
/// line. A line that cannot be kept is refused, because leaving it out would count its files.
pub(super) fn read_ignored(root: &Path, file: &Path, found: &mut Found) -> Option<Node> {
    found
        .files
        .entry(file.to_owned())
        .or_insert(ConfigFile::Required);
    if found.given(file).is_none()
        && let Err(e) = fastgate_base::fs::inspect::regular(root, Path::new(super::FASTIGNORE))
    {
        found.faults.push(unreadable(file, &e));
        return None;
    }
    let text = found.read_file(file)?;
    let shown = shown(root, file);
    let mut items = Vec::new();
    for (line, number) in text.lines().zip(1..) {
        let source = Source::File {
            file: shown.clone(),
            line: number,
            column: 1,
        };
        if !line.starts_with('#') && !line.trim().is_empty() {
            let mut node = Node::new(Value::String(line.to_owned()), source);
            node.local_index = Some(items.len());
            items.push(node);
        }
    }
    let top = Source::File {
        file: shown,
        line: 1,
        column: 1,
    };
    let mut tree = Node::new(Value::Table(Default::default()), top.clone());
    let list = Node::new(Value::Array(items), top.clone());
    let entry = Entry {
        key_source: top,
        node: list,
    };
    tree.put(&["ignore"], entry);
    Some(tree)
}

/// Open without waiting for a FIFO producer, then inspect the descriptor actually read.
pub(in crate::config) fn read_regular(path: &Path) -> io::Result<String> {
    let mut options = std::fs::File::options();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NONBLOCK);
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("a regular configuration file is required"));
    }
    config_text(file)
}

/// The most bytes read from one config file. A config is a few KiB, and a longer file is an error
/// that names it, never a config cut short.
const CONFIG_CAP: usize = 8 << 20;

/// The whole text of the open config `file`: UTF-8 of at most [`CONFIG_CAP`] bytes.
fn config_text(file: impl Read) -> io::Result<String> {
    let bytes = regular::read_from(file, CONFIG_CAP).map_err(|refused| match refused {
        Refused::Failed(error) => error,
        Refused::TooLong => io::Error::other(format!(
            "larger than {} MiB, the most read from one config file",
            CONFIG_CAP >> 20
        )),
        Refused::NotRegular(what) => io::Error::other(format!("{what}, not a regular file")),
    })?;
    String::from_utf8(bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

/// The path a source shows: relative to the root under it, absolute elsewhere.
pub(super) fn shown(root: &Path, file: &Path) -> PathBuf {
    if root.as_os_str().is_empty() {
        return file.to_path_buf();
    }
    file.strip_prefix(root)
        .map_or_else(|_| file.to_path_buf(), Path::to_path_buf)
}
