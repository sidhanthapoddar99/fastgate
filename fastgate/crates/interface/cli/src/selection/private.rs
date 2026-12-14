//! Config files that belong to one person, which Git must not hold.

use fastgate_diag::{Diagnostic, Location, codes};
use fastgate_workspace::config::{LOCAL_FILE, LOCAL_FOLDER, Loaded};
use fastgate_workspace::git::Repo;
use std::path::Path;

/// One warning for each of them that Git tracks.
pub(super) fn tracked(loaded: &Loaded, files: &[String]) -> Vec<Diagnostic> {
    let found = files.iter().filter(|path| is_private(loaded, path));
    found
        .map(|path| warning(loaded, path, "Git tracks", "keep it out of the index"))
        .collect()
}

/// One warning for each file of the project's private folder that neither Git's index nor its
/// ignore rules know, because the next `git add` would take it.
pub(super) fn unignored(
    loaded: &Loaded,
    repo: &Repo,
    tracked: &[String],
) -> fastgate_diag::Result<Vec<Diagnostic>> {
    let mut found = Vec::new();
    for file in loaded.consulted_files.keys() {
        let path = file.strip_prefix(&loaded.root).ok().and_then(Path::to_str);
        let Some(path) = path.filter(|path| *path != LOCAL_FILE && is_private(loaded, path)) else {
            continue;
        };
        if !tracked.iter().any(|known| known == path) && !repo.ignores(path)? {
            let fix = "name it in .fastgate/.gitignore with the line `local/`";
            found.push(warning(loaded, path, "Git does not ignore", fix));
        }
    }
    Ok(found)
}

fn is_private(loaded: &Loaded, path: &str) -> bool {
    let path = Path::new(path);
    path == Path::new(LOCAL_FILE)
        || (path.parent() == Some(Path::new(LOCAL_FOLDER))
            && loaded.folder_declares(path).unwrap_or(true))
}

fn warning(loaded: &Loaded, path: &str, what: &str, fix: &str) -> Diagnostic {
    Diagnostic::warning(
        &codes::config::TRACKED_LOCAL,
        format!("{what} {path}; {fix}"),
    )
    .at(Location::file(loaded.root.join(path)))
}
