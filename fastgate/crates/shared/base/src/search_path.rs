//! The search path every workload and every lint, format and type-check tool gets. It is the
//! inherited or configured one without the entries that differ between two terminals and find no
//! program, so a new terminal keeps the passes of the last one. The order stays, so each program is
//! still found at its first place.

use crate::executable::which;
use std::ffi::{OsStr, OsString};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// Two folder names in a row that a coding agent makes anew for each session and puts first.
const SESSION_FOLDERS: [(&str, &str); 1] = [(".codex", "tmp")];

/// `search` without its repeated, empty and missing entries, the folders of one agent session and
/// the private folders fastgate never opens, because no key could name a program found there. A
/// missing folder inside the project at `root` stays, because the run itself may make it.
pub fn tidied(root: &Path, search: &OsStr) -> Result<String, &'static str> {
    let mut kept: Vec<PathBuf> = Vec::new();
    for entry in std::env::split_paths(search) {
        if !entry.as_os_str().is_empty()
            && !crate::forbidden(&root.join(&entry))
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

/// The entries of `search` that [`tidied`] leaves out because a part of their path is a name
/// fastgate never opens, such as a virtual environment at `<project>/.env`, in their order.
pub fn hidden(root: &Path, search: &OsStr) -> Vec<PathBuf> {
    std::env::split_paths(search)
        .filter(|entry| !entry.as_os_str().is_empty() && crate::forbidden(&root.join(entry)))
        .collect()
}

/// When [`tidied`] changes which `name` a workload starts from `cwd`: the folder it left out of
/// `search` that holds `name` before any folder it keeps. It asks a left-out folder only whether
/// `name` is a program there, and asks nothing when `search` leaves no folder out.
pub fn hidden_program(root: &Path, cwd: &Path, search: &OsStr, name: &str) -> Option<PathBuf> {
    let hidden = hidden(root, search);
    if hidden.is_empty() || name.contains(['/', '\\']) {
        return None;
    }
    let holds = |folder: &Path| which(cwd, folder.as_os_str(), name).is_some();
    let entries = std::env::split_paths(search).filter(|entry| !entry.as_os_str().is_empty());
    for entry in entries {
        if hidden.contains(&entry) {
            if holds(&entry) {
                return Some(entry);
            }
        } else if holds(&entry) {
            return None;
        }
    }
    None
}

/// Why [`tidied`] leaves `folder` out: the part of its path that fastgate never opens.
pub fn left_out(folder: &Path) -> String {
    format!(
        "`{}` is left out of the `PATH` of every test and check tool, because {}",
        folder.display(),
        never_opened(folder)
    )
}

/// The part of `folder`'s path that fastgate never opens, and why.
pub fn never_opened(folder: &Path) -> String {
    let part = (folder.components())
        .map(|part| Path::new(part.as_os_str()))
        .find(|part| crate::forbidden(part))
        .unwrap_or(folder);
    let part = part.display();
    format!("its path holds `{part}`, a name fastgate never opens since it can hold credentials")
}

/// [`refusal`] when tidying the `PATH` of a workload whose own `env` is `own` changes which
/// `name` it starts from `cwd`.
pub fn refused(
    (root, cwd): (&Path, &Path),
    own: &std::collections::BTreeMap<String, String>,
    name: &str,
) -> Option<String> {
    let fold = |name: &String| crate::env::fold_name(name.clone()) == "PATH";
    let configured = own
        .iter()
        .find(|(name, _)| fold(name))
        .map(|(_, value)| value);
    let search = of(configured)?;
    hidden_program(root, cwd, &search, name).map(|folder| refusal(&folder, name))
}

/// What to do about a folder [`left_out`] names.
pub const RENAME: &str = "Rename the folder, such as a virtual environment at `.env` to `.venv`.";

/// The refusal of a workload whose `name` [`hidden_program`] found in `folder`.
pub fn refusal(folder: &Path, name: &str) -> String {
    format!(
        "{}. It holds `{name}`, so the run would start another `{name}` than your shell does. \
         {RENAME}",
        left_out(folder)
    )
}

/// The search path a workload starts from: the configured one, else fastgate's own.
pub fn of(configured: Option<&String>) -> Option<OsString> {
    configured
        .map(OsString::from)
        .or_else(|| std::env::var_os("PATH"))
}

/// fastgate's own `PATH` as a tool for the project at `root` gets it: [`tidied`], or as it is when
/// it cannot be tidied, because a tool without a `PATH` would search other places.
pub fn own(root: &Path) -> Option<OsString> {
    let search = std::env::var_os("PATH")?;
    Some(tidied(root, &search).map_or(search, OsString::from))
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

    #[cfg(all(test, unix))]
    mod unix {
        use std::path::PathBuf;

        /// Only a left-out folder ahead of every kept copy changes the program, so only it refuses.
        #[test]
        fn a_left_out_folder_refuses_only_when_it_comes_first_with_the_program() {
            use std::os::unix::fs::PermissionsExt;
            let dir = tempfile::tempdir().unwrap();
            let (root, hidden, kept) = (
                dir.path(),
                dir.path().join(".env/bin"),
                dir.path().join("bin"),
            );
            for folder in [&hidden, &kept] {
                std::fs::create_dir_all(folder).unwrap();
                let program = folder.join("tool");
                std::fs::write(&program, "#!/bin/sh\n").unwrap();
                std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            let search = |order: [&PathBuf; 2]| std::env::join_paths(order).unwrap();
            let first =
                crate::search_path::hidden_program(root, root, &search([&hidden, &kept]), "tool");
            assert_eq!(first, Some(hidden.clone()));
            let after =
                crate::search_path::hidden_program(root, root, &search([&kept, &hidden]), "tool");
            assert_eq!(after, None);
            let elsewhere =
                crate::search_path::hidden_program(root, root, &search([&hidden, &kept]), "other");
            assert_eq!(elsewhere, None);
            assert_eq!(
                crate::search_path::hidden(root, &search([&kept, &hidden])),
                [hidden]
            );
        }
    }
}
