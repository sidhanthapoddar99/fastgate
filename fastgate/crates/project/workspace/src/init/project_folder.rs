//! The project's own `.fastgate/` folder, as a new project gets it.

use crate::config::{PROJECT_FOLDER, folder_is_home};
use fastgate_base::fs::atomic::{self, Written};
use fastgate_diag::{Diagnostic, Location, codes::config as code, codes::home};
use std::io::ErrorKind;
use std::path::Path;

/// A file of the folder, by its path from the project root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewFile {
    pub path: &'static str,
    text: &'static str,
}

const IGNORE: NewFile = NewFile {
    path: ".fastgate/.gitignore",
    text: "local/\n",
};
/// It defines nothing, so it changes no run. It shows what the folder is for, and Git keeps the
/// folder because of it.
const EXAMPLE: NewFile = NewFile {
    path: ".fastgate/targets/example.toml",
    text: include_str!("example.toml"),
};
const TARGETS: &str = ".fastgate/targets";

/// The files that the project's folder lacks. None when the folder is fastgate's own home, and no
/// example beside files that someone put there.
pub fn missing(
    root: &Path,
    home: Option<&Path>,
    user_home: Option<&Path>,
) -> fastgate_diag::Result<Vec<NewFile>> {
    if folder_is_home(root, home, user_home) {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    if folder(root, PROJECT_FOLDER)? {
        let ignore = root.join(IGNORE.path);
        match std::fs::symlink_metadata(&ignore) {
            Ok(_) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => files.push(IGNORE),
            Err(e) => return Err(Diagnostic::io(&code::UNREADABLE, &ignore, "read", &e).into()),
        }
        if !folder(root, TARGETS)? || empty(&root.join(TARGETS))? {
            files.push(EXAMPLE);
        }
    } else {
        files.extend([IGNORE, EXAMPLE]);
    }
    Ok(files)
}

/// Writes `files` below `root`, with a warning for each that a power cut may still take back. One
/// that another process made in the meantime stays as it is.
pub fn make(root: &Path, files: &[NewFile]) -> fastgate_diag::Result<Vec<Diagnostic>> {
    let mut warnings = Vec::new();
    for file in files {
        let path = root.join(file.path);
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

fn empty(folder: &Path) -> fastgate_diag::Result<bool> {
    let mut entries = std::fs::read_dir(folder)
        .map_err(|e| Diagnostic::io(&code::UNREADABLE, folder, "read", &e))?;
    Ok(entries.next().is_none())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Find, LoadOptions, load};

    fn paths(files: &[NewFile]) -> Vec<&str> {
        files.iter().map(|file| file.path).collect()
    }

    #[test]
    fn only_what_is_missing_is_made_and_nothing_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let both = missing(root, None, None).unwrap();
        assert_eq!(paths(&both), [IGNORE.path, EXAMPLE.path]);
        std::fs::create_dir_all(root.join(TARGETS)).unwrap();
        assert_eq!(missing(root, None, None).unwrap().len(), 2, "empty folders");
        std::fs::write(root.join(IGNORE.path), "mine\n").unwrap();
        make(root, &both).unwrap();
        let held = std::fs::read_to_string(root.join(IGNORE.path)).unwrap();
        assert_eq!(held, "mine\n");
        assert_eq!(missing(root, None, None).unwrap(), []);
        std::fs::rename(root.join(EXAMPLE.path), root.join(TARGETS).join("own.toml")).unwrap();
        assert_eq!(missing(root, None, None).unwrap(), [], "an own file");
    }

    #[test]
    fn fastgates_own_home_never_becomes_a_project_folder() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join(PROJECT_FOLDER);
        assert_eq!(missing(dir.path(), Some(&home), None).unwrap(), []);
        assert_eq!(missing(dir.path(), None, Some(dir.path())).unwrap(), []);
    }

    #[test]
    fn a_file_in_the_folders_place_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(PROJECT_FOLDER), "").unwrap();
        let why = missing(dir.path(), None, None).unwrap_err();
        assert!(why.cause.contains("is no folder"), "{}", why.cause);
    }

    /// The example loads as it is, and so does what it shows once its comment signs are gone.
    #[test]
    fn the_example_adds_nothing_and_shows_a_config_that_loads() {
        let load = |example: &str| {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            make(root, &[EXAMPLE]).unwrap();
            std::fs::write(root.join(EXAMPLE.path), example).unwrap();
            let file = root.join("fastgate.toml");
            std::fs::write(&file, "[boundary.suite]\npaths = ['**']\n[target.py]\nboundary = 'suite'\nrunner = 'pytest'\n").unwrap();
            load(&LoadOptions::files_only(Find::File(file))).expect("loads")
        };
        let plain = load(EXAMPLE.text);
        assert_eq!(plain.config.model.targets.len(), 1);
        assert!(plain.warnings.is_empty(), "{:?}", plain.warnings);
        let shown = |line: &str| {
            let text = line.strip_prefix("# ")?;
            (text.starts_with('[') || text.contains(" = ")).then(|| format!("{text}\n"))
        };
        let shown = load(&EXAMPLE.text.lines().filter_map(shown).collect::<String>());
        assert_eq!(shown.config.model.targets.len(), 2);
        assert_eq!(shown.config.runs["py"].skips.len(), 1);
    }
}
