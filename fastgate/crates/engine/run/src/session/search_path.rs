//! The search path every workload gets. It is the inherited or configured one without the entries
//! that differ between two terminals and find no program, so a new terminal keeps the passes of the
//! last one. The order stays, so each program is still found at its first place.

use std::ffi::{OsStr, OsString};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// Two folder names in a row that a coding agent makes anew for each session and puts first.
const SESSION_FOLDERS: [(&str, &str); 1] = [(".codex", "tmp")];

/// `search` without its repeated, empty and missing entries, the folders of one agent session and
/// the private folders fastgate never opens, because no key could name a program found there. A
/// missing folder inside the project at `root` stays, because the run itself may make it.
pub(crate) fn tidied(root: &Path, search: &OsStr) -> Result<String, &'static str> {
    let mut kept: Vec<PathBuf> = Vec::new();
    for entry in std::env::split_paths(search) {
        if !entry.as_os_str().is_empty()
            && !fastgate_base::forbidden(&root.join(&entry))
            && !of_one_session(&entry)
            && !missing(root, &entry)
            && !kept.contains(&entry)
        {
            kept.push(entry);
        }
    }
    if kept.is_empty() {
        return Err("PATH has no usable entries after removing private paths");
    }
    std::env::join_paths(kept)
        .map_err(|_| "the workload PATH cannot be represented")?
        .into_string()
        .map_err(|_| "the workload PATH is not valid UTF-8")
}

/// The search path a workload starts from: the configured one, else fastgate's own.
pub(super) fn of(configured: Option<&String>) -> Option<OsString> {
    configured
        .map(OsString::from)
        .or_else(|| std::env::var_os("PATH"))
}

fn of_one_session(entry: &Path) -> bool {
    let names: Vec<_> = entry.components().map(|part| part.as_os_str()).collect();
    names.windows(2).any(|pair| {
        SESSION_FOLDERS
            .iter()
            .any(|(first, second)| pair[0] == *first && pair[1] == *second)
    })
}

fn missing(root: &Path, entry: &Path) -> bool {
    entry.is_absolute()
        && !entry.starts_with(root)
        && std::fs::metadata(entry)
            .is_err_and(|why| matches!(why.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory))
}

#[cfg(test)]
mod tests {
    use super::tidied;
    use std::path::{Path, PathBuf};

    fn tidy(root: &Path, entries: &[PathBuf]) -> Vec<PathBuf> {
        let search = std::env::join_paths(entries).unwrap();
        std::env::split_paths(&tidied(root, &search).unwrap()).collect()
    }

    #[test]
    fn repeated_empty_missing_and_one_session_entries_go_and_the_order_stays() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        for name in ["b", "a", ".codex/tmp/arg0/one", "project"] {
            std::fs::create_dir_all(at(name)).unwrap();
        }
        let root = at("project");
        let entries = [
            at(".codex/tmp/arg0/one"),
            at("b"),
            PathBuf::new(),
            at("a"),
            at("gone"),
            at("b"),
        ];
        assert_eq!(tidy(&root, &entries), [at("b"), at("a")]);
    }

    #[test]
    fn a_missing_folder_of_the_project_and_a_relative_one_stay() {
        let dir = tempfile::tempdir().unwrap();
        let entries = [dir.path().join("built/bin"), PathBuf::from("bin")];
        assert_eq!(tidy(dir.path(), &entries), entries);
    }

    #[test]
    fn a_private_folder_goes_and_nothing_else_left_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let private = dir.path().join(".cswap/shims");
        std::fs::create_dir_all(&private).unwrap();
        let entries = [private.clone(), dir.path().to_owned()];
        assert_eq!(tidy(dir.path(), &entries), [dir.path()]);
        let why = tidied(dir.path(), private.as_os_str()).unwrap_err();
        assert!(why.contains("no usable entries"), "{why}");
    }
}
