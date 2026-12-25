//! The project's own `.fastgate/` folder, as a new project gets it.

use crate::config::PROJECT_FOLDER;
use crate::config::load::boundary_file;
use fastgate_base::fs::atomic::{self, Written};
use fastgate_diag::{Diagnostic, Location, codes::config as code, codes::home};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// The settings of the whole project, whose file marks its main folder.
pub const CONFIG: &str = ".fastgate/fastgate.yaml";

/// A file of the folder, by its path from the project root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewFile {
    pub path: String,
    pub text: String,
}

impl NewFile {
    /// The file of boundary `name`.
    pub fn boundary(name: &str, text: String) -> Self {
        let path = format!("{}/{name}.yaml", boundary_file::FOLDER);
        Self { path, text }
    }
}

const IGNORE: &str = ".fastgate/.gitignore";

/// The files that the project's folder lacks, whatever its boundaries are.
pub fn missing(root: &Path) -> fastgate_diag::Result<Vec<NewFile>> {
    let ignore = NewFile {
        path: IGNORE.to_owned(),
        text: "local/\n".to_owned(),
    };
    if !folder(root, PROJECT_FOLDER)? {
        return Ok(vec![ignore]);
    }
    let path = root.join(IGNORE);
    match std::fs::symlink_metadata(&path) {
        Ok(_) => Ok(Vec::new()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(vec![ignore]),
        Err(e) => Err(Diagnostic::io(&code::UNREADABLE, &path, "read", &e).into()),
    }
}

/// The first boundary file already there, which an init would have to leave out of its answer.
pub fn first_boundary(root: &Path) -> fastgate_diag::Result<Option<String>> {
    first(root, ".yaml")
}

/// A file of the form that fastgate 0.8 read: one of `names`, or a boundary's.
pub fn older_config(root: &Path, names: &[&str]) -> fastgate_diag::Result<Option<PathBuf>> {
    let mut paths = names.iter().map(|name| root.join(name));
    if let Some(path) = paths.find(|path| std::fs::symlink_metadata(path).is_ok()) {
        return Ok(Some(path));
    }
    Ok(first(root, ".toml")?.map(|file| root.join(file)))
}

fn first(root: &Path, end: &str) -> fastgate_diag::Result<Option<String>> {
    if !folder(root, PROJECT_FOLDER)? || !folder(root, boundary_file::FOLDER)? {
        return Ok(None);
    }
    let path = root.join(boundary_file::FOLDER);
    let unread = |e| Diagnostic::io(&code::UNREADABLE, &path, "read", &e);
    let mut names = Vec::new();
    for entry in std::fs::read_dir(&path).map_err(unread)? {
        names.push(entry.map_err(unread)?.file_name());
    }
    let names = names.iter().map(|name| name.to_string_lossy());
    let first = names.filter(|name| name.ends_with(end)).min();
    Ok(first.map(|name| format!("{}/{name}", boundary_file::FOLDER)))
}

/// Writes `files` below `root`, with a warning for each that a power cut may still take back. One
/// that another process made in the meantime stays as it is.
pub fn make(root: &Path, files: &[NewFile]) -> fastgate_diag::Result<Vec<Diagnostic>> {
    let mut warnings = Vec::new();
    for file in files {
        let path = root.join(&file.path);
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)
                .map_err(|e| Diagnostic::io(&code::UNREADABLE, folder, "made", &e))?;
        }
        let (_, written) = atomic::create_new(&path, file.text.as_bytes())?;
        warnings.extend(unflushed(written, &path));
    }
    Ok(warnings)
}

/// The warning for a file whose folder could not be flushed after the file was written.
pub fn unflushed(written: Written, path: &Path) -> Option<Diagnostic> {
    let Written::DurabilityUnknown(e) = written else {
        return None;
    };
    let why = format!("the file was written, but its directory could not be flushed: {e}");
    Some(Diagnostic::warning(&home::HOME_IO, why).at(Location::file(path)))
}

/// Whether the folder is there. Anything else in its place, a link too, is refused, because a
/// write through it would land somewhere the project does not hold.
fn folder(root: &Path, name: &str) -> fastgate_diag::Result<bool> {
    let path = root.join(name);
    match std::fs::symlink_metadata(&path) {
        Ok(found) if found.is_dir() => Ok(true),
        Ok(_) => {
            let why = format!("{name} is no folder, so the project's files cannot go into it");
            Err(Diagnostic::error(&code::BAD_VALUE, why)
                .at(Location::file(&path))
                .into())
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(Diagnostic::io(&code::UNREADABLE, &path, "read", &e).into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_is_missing_is_made_and_nothing_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let new = missing(root).unwrap();
        assert_eq!(new[0].path, IGNORE);
        std::fs::create_dir(root.join(PROJECT_FOLDER)).unwrap();
        assert_eq!(missing(root).unwrap(), new, "an empty folder");
        std::fs::write(root.join(IGNORE), "mine\n").unwrap();
        make(root, &new).unwrap();
        let held = std::fs::read_to_string(root.join(IGNORE)).unwrap();
        assert_eq!(held, "mine\n");
        assert_eq!(missing(root).unwrap(), []);
    }

    #[test]
    fn a_boundary_file_that_is_there_is_found() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(first_boundary(dir.path()).unwrap(), None);
        for name in ["web", "api"] {
            let file = NewFile::boundary(name, "paths: []\n".to_owned());
            make(dir.path(), &[file]).unwrap();
        }
        let first = first_boundary(dir.path()).unwrap();
        assert_eq!(first.as_deref(), Some(".fastgate/boundaries/api.yaml"));
    }

    #[test]
    fn a_file_in_the_folders_place_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(PROJECT_FOLDER), "").unwrap();
        let why = missing(dir.path()).unwrap_err();
        assert!(why.cause.contains("is no folder"), "{}", why.cause);
    }
}
