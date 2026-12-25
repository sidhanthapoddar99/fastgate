//! Finds the project file: named outright, or walked up to from a folder, never past the
//! checkout root.

use super::{Find, PROJECT_FILE};
use fastgate_diag::{Diagnostic, codes};
use std::path::{Path, PathBuf};

/// The project's own file, from its main folder.
pub(in crate::config) const MAIN_FILE: &str = ".fastgate/fastgate.yaml";

pub(super) const LEGACY_PROJECT_FILE: &str = "fast-gate.toml";

/// The project file and its root.
pub fn find(how: &Find) -> fastgate_diag::Result<(PathBuf, PathBuf)> {
    find_with(how, &[], |_, _| {})
}

/// What an absent path found by the walk was looked up as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Absent {
    /// A config file that could have been there.
    Config,
    /// A `.git` whose absence let the walk go on to the folder above.
    Boundary,
}

/// `unwritten` names files that a writer has the text of and that are not on the disk yet.
pub(super) fn find_with(
    how: &Find,
    unwritten: &[PathBuf],
    missing: impl FnMut(&Path, Absent),
) -> fastgate_diag::Result<(PathBuf, PathBuf)> {
    match how {
        Find::File(file) => {
            let file = std::path::absolute(file).map_err(|e| unreadable(file, &e))?;
            if file
                .file_name()
                .is_some_and(|name| name == LEGACY_PROJECT_FILE)
            {
                return Err(stale_project_config(&file));
            }
            if unwritten.contains(&file)
                && let Some(root) = file.parent().and_then(Path::parent)
            {
                return Ok((root.to_owned(), file));
            }
            if !file.is_file() {
                return Err(Diagnostic::error(
                    &codes::config::NOT_FOUND,
                    format!("{} is not a file", file.display()),
                )
                .into());
            }
            let (Some(folder), Some(name)) = (file.parent(), file.file_name()) else {
                let not_a_file = std::io::Error::from(std::io::ErrorKind::InvalidInput);
                return Err(unreadable(&file, &not_a_file).into());
            };
            let file = resolved(folder)?.join(name);
            Ok((root_of(&file).to_owned(), file))
        }
        Find::Upward(start) => {
            let start = std::path::absolute(start).map_err(|e| unreadable(start, &e))?;
            upward(&resolved(&start)?, missing)
        }
    }
}

/// The main folder of the project whose own file is `file`.
pub fn root_of(file: &Path) -> &Path {
    let folder = file.parent().unwrap_or(file);
    match super::form::is_main(file) {
        true => folder.parent().unwrap_or(folder),
        false => folder,
    }
}

/// `folder` with every link resolved. Git, the store and the build tools name a checkout by its
/// resolved folder, so the project's root takes that one spelling whatever path the user typed. A
/// folder that cannot be resolved is an error that names it, never the path as typed.
fn resolved(folder: &Path) -> fastgate_diag::Result<PathBuf> {
    fastgate_base::path::canonical(folder)
        .map_err(|e| Diagnostic::io(&codes::config::UNREADABLE, folder, "resolved", &e).into())
}

/// The first project file in `start` or a folder above it, stopping at the nearest checkout
/// root: a folder that holds `.git`, as a folder or as a worktree's file. A parent checkout's
/// config is another project's, so the walk never crosses into it.
fn upward(
    start: &Path,
    mut missing: impl FnMut(&Path, Absent),
) -> fastgate_diag::Result<(PathBuf, PathBuf)> {
    for dir in start.ancestors() {
        let main = dir.join(MAIN_FILE);
        if present(&main)? && !is_home(dir) {
            return Ok((dir.to_path_buf(), main));
        }
        missing(&main, Absent::Config);
        let file = dir.join(PROJECT_FILE);
        if present(&file)? {
            return Ok((dir.to_path_buf(), file));
        }
        let legacy = dir.join(LEGACY_PROJECT_FILE);
        match std::fs::symlink_metadata(&legacy) {
            Ok(_) => return Err(stale_project_config(&legacy)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => missing(&legacy, Absent::Config),
            Err(e) => return Err(unreadable(&legacy, &e).into()),
        }
        missing(&file, Absent::Config);
        let boundary = dir.join(".git");
        if present(&boundary)? {
            return Err(Diagnostic::error(
                &codes::config::NOT_FOUND,
                format!(
                    "no {MAIN_FILE} between {} and its checkout root {}",
                    start.display(),
                    dir.display()
                ),
            )
            .into());
        }
        missing(&boundary, Absent::Boundary);
    }
    Err(Diagnostic::error(
        &codes::config::NOT_FOUND,
        format!(
            "no {MAIN_FILE} in {} or any folder above it",
            start.display()
        ),
    )
    .into())
}

/// Whether the folder's `.fastgate` is fastgate's home, whose `fastgate.yaml` is this computer's.
fn is_home(dir: &Path) -> bool {
    let named = std::env::var_os(fastgate_base::env::HOME_ENV).map(PathBuf::from);
    super::folder_is_home(dir, named.as_deref(), std::env::home_dir().as_deref())
}

fn stale_project_config(file: &Path) -> Box<Diagnostic> {
    Diagnostic::error(
        &codes::config::UNREADABLE,
        format!(
            "{} uses the old project filename. Rename it to `{PROJECT_FILE}`",
            file.display()
        ),
    )
    .at(fastgate_diag::Location::file(file.to_path_buf()))
    .into()
}

/// Whether an optional file is there. Only a file known to be absent is absent: a lookup that
/// fails for any other reason is an error, because a layer that is silently skipped changes
/// the config.
pub(super) fn present(file: &Path) -> fastgate_diag::Result<bool> {
    // The link itself is looked at first, so a link to nothing is not taken for no file.
    match std::fs::symlink_metadata(file) {
        Ok(m) if m.file_type().is_symlink() => match std::fs::metadata(file) {
            Ok(_) => Ok(true),
            Err(e) => Err(Diagnostic::error(
                &codes::config::UNREADABLE,
                format!("{} is a link that leads nowhere: {e}", file.display()),
            )
            .at(fastgate_diag::Location::file(file.to_path_buf()))
            .into()),
        },
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(unreadable(file, &e).into()),
    }
}

pub(super) fn unreadable(file: &Path, e: &std::io::Error) -> Diagnostic {
    Diagnostic::io(&codes::config::UNREADABLE, file, "read", e)
}
