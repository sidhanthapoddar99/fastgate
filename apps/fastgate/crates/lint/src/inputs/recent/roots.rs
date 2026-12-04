//! Resolved tree roots, individual inputs and namespace candidates for a native check.

use super::invalid;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Default, Deserialize, Serialize)]
pub(crate) struct Roots {
    pub(super) trees: BTreeSet<PathBuf>,
    pub(super) entries: BTreeSet<PathBuf>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(crate) cargo_scratch: BTreeSet<PathBuf>,
    #[serde(skip)]
    pub(super) candidates: BTreeSet<PathBuf>,
    #[serde(skip)]
    anchors: BTreeSet<PathBuf>,
}

impl Roots {
    pub(crate) fn tree(&mut self, path: PathBuf) {
        self.trees.insert(path);
    }

    pub(crate) fn entry(&mut self, path: PathBuf) {
        self.entries.insert(path);
    }

    pub(crate) fn anchor(&mut self, path: PathBuf) {
        self.anchors.insert(path);
    }

    pub(crate) fn candidate(&mut self, path: PathBuf) {
        self.candidates.insert(path);
    }

    pub(super) fn ancestry(&self) -> impl Iterator<Item = &Path> {
        self.trees.iter().map(PathBuf::as_path).chain(
            self.entries
                .iter()
                .chain(&self.anchors)
                .chain(&self.candidates)
                .filter_map(|path| path.parent()),
        )
    }

    pub(crate) fn import_path(&mut self, path: PathBuf) -> io::Result<()> {
        if !path.is_absolute() || fastgate_observe::forbidden(&path) {
            return Err(invalid());
        }
        let path = if path.components().any(|part| part == Component::ParentDir) {
            // Retain a binding only when the spelling resolves without an ambiguous link hop.
            let plain = crate::finding::lexical(&path);
            if path.canonicalize()? != plain {
                return Err(invalid());
            }
            plain
        } else {
            path
        };
        match path.metadata() {
            Ok(meta) if meta.is_dir() => self.tree(path),
            Ok(meta) if meta.is_file() => self.entry(path),
            Ok(_) => return Err(invalid()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let missing = path
                    .ancestors()
                    .find(|part| part.parent().is_some_and(Path::is_dir))
                    .ok_or_else(invalid)?;
                self.candidate(missing.to_owned());
            }
            Err(error) => return Err(error),
        }
        Ok(())
    }

    pub(crate) fn dependency(&mut self, project: &Path, file: &Path) -> io::Result<()> {
        self.anchor(file.to_owned());
        if file.starts_with(project) {
            return Ok(());
        }
        let namespace = file
            .ancestors()
            .find(|path| path.file_name().is_some_and(|name| name == "node_modules"));
        let root = match namespace {
            Some(root) => root,
            None => nearest_package(file)?
                .or_else(|| file.parent())
                .ok_or_else(invalid)?,
        };
        self.tree(root.to_owned());
        Ok(())
    }

    pub(crate) fn add(&mut self, other: Self) {
        self.trees.extend(other.trees);
        self.entries.extend(other.entries);
        self.cargo_scratch.extend(other.cargo_scratch);
    }

    pub(crate) fn cache_paths(&self) -> (&BTreeSet<PathBuf>, impl Iterator<Item = &PathBuf>) {
        (&self.trees, self.entries.iter().chain(&self.candidates))
    }
}

/// A linked package or a custom type root can resolve outside the node_modules namespace.
pub(crate) fn nearest_package(entry: &Path) -> io::Result<Option<&Path>> {
    for dir in entry.ancestors().skip(1) {
        match dir.join("package.json").metadata() {
            Ok(meta) if meta.is_file() => return Ok(Some(dir)),
            Ok(_) => return Err(invalid()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}
