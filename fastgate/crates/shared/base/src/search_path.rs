//! The search path every workload and every lint, format and type-check tool gets. It is the
//! inherited or configured one without the entries that differ between two terminals and find no
//! program, so a new terminal keeps the passes of the last one. The order stays, so each program is
//! still found at its first place.

use crate::executable::which;
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// `search` without its repeated, empty and missing entries and
/// the private folders fastgate never opens, because no key could name a program found there. A
/// missing folder inside the project at `root` stays, because the run itself may make it.
pub fn tidied(root: &Path, search: &OsStr) -> Result<String, &'static str> {
    let kept = kept(root, search);
    if kept.is_empty() {
        return Err(NONE_LEFT);
    }
    std::env::join_paths(kept)
        .map_err(|_| "the workload PATH cannot be represented")?
        .into_string()
        .map_err(|_| "the workload PATH is not valid UTF-8")
}

const NONE_LEFT: &str = "PATH has no usable entries after removing private paths";

fn kept(root: &Path, search: &OsStr) -> Vec<PathBuf> {
    let mut kept: Vec<PathBuf> = Vec::new();
    for entry in std::env::split_paths(search) {
        if !entry.as_os_str().is_empty()
            && !crate::forbidden(&root.join(&entry))
            && !missing(root, &entry)
            && !kept.contains(&entry)
        {
            kept.push(entry);
        }
    }
    kept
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
    own: &BTreeMap<String, String>,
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

/// fastgate's own `PATH` as every check tool of the project at `root` gets it: with the entries
/// [`tidied`] keeps, or none when fastgate has no `PATH`. An error when only private folders are
/// on it.
///
/// It is made once per process and project, because a pass is kept under it: a folder that appears
/// or goes while a check runs must not give the tool another path than the one its key holds.
pub fn own(root: &Path) -> Result<Option<OsString>, &'static str> {
    static MADE: Mutex<BTreeMap<PathBuf, Result<Option<OsString>, &'static str>>> =
        Mutex::new(BTreeMap::new());
    let mut made = crate::sync::lock(&MADE);
    if let Some(known) = made.get(root) {
        return known.clone();
    }
    let search = std::env::var_os("PATH");
    let answer = search.map(|search| for_tools(root, search)).transpose();
    made.insert(root.to_owned(), answer.clone());
    answer
}

fn for_tools(root: &Path, search: OsString) -> Result<OsString, &'static str> {
    let kept = kept(root, &search);
    match kept.is_empty() {
        false => std::env::join_paths(kept).map_err(|_| "PATH cannot be represented"),
        // Nothing private is on it, so the tool may as well get it as it is.
        true if hidden(root, &search).is_empty() => Ok(search),
        true => Err(NONE_LEFT),
    }
}

/// `search` as the key of a pass holds it: without the folders that change no lookup, so they cost
/// no pass. The launch keeps them all. Folders of the project at `root` always count, because a run
/// can fill them, and so does a folder that nobody can read.
///
/// It is judged once per process, so every check of a run is kept under the same answer. The next
/// run judges again, and sees a program that such a folder got since.
pub fn for_key(root: &Path, search: &OsStr) -> OsString {
    type Judged = BTreeMap<(PathBuf, OsString), OsString>;
    static JUDGED: Mutex<Judged> = Mutex::new(BTreeMap::new());
    let asked = (root.to_owned(), search.to_owned());
    let mut judged = crate::sync::lock(&JUDGED);
    let answer = judged
        .entry(asked)
        .or_insert_with_key(|(root, search)| counted(root, search));
    answer.clone()
}

fn counted(root: &Path, search: &OsStr) -> OsString {
    let all: Vec<_> = std::env::split_paths(search).collect();
    let mut met = Vec::new();
    let kept: Vec<_> = (all.iter())
        .filter(|entry| counts(root, entry, &mut met))
        .collect();
    if kept.len() == all.len() {
        return search.to_owned();
    }
    std::env::join_paths(kept).unwrap_or_else(|_| search.to_owned())
}

/// Whether `entry` can change what a lookup finds. `met` holds the folders before it: under a second
/// name, such as `/bin` for `/usr/bin`, a folder finds nothing that it did not find before.
/// An agent's own folder holds its guards. A known program that is found there counts by itself.
fn counts(root: &Path, entry: &Path, met: &mut Vec<PathBuf>) -> bool {
    if entry.is_relative() {
        return true;
    }
    let place = crate::path::canonical(entry).unwrap_or_else(|_| entry.to_owned());
    let again = met.contains(&place);
    let outside = |folder: &Path| !folder.starts_with(root) && !root.starts_with(folder);
    let idle = outside(entry)
        && outside(&place)
        && (again || agent_folders().contains(&entry.to_owned()) || holds_no_file(entry));
    met.push(place);
    !idle
}

/// Whether `folder` is missing or holds folders only. Any file counts, not only a program: a shell's
/// `.` reads one from the search path that nobody may execute, and Windows loads libraries from it.
fn holds_no_file(folder: &Path) -> bool {
    let is_folder = |found: std::io::Result<std::fs::DirEntry>| {
        found
            .and_then(|found| found.file_type())
            .is_ok_and(|kind| kind.is_dir())
    };
    match std::fs::read_dir(folder) {
        Ok(mut found) => found.all(is_folder),
        Err(why) => matches!(why.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory),
    }
}

/// The folders of `search`, in their order, as a person reads them: those of the project at `root`
/// by their path in it, so they are alike in every worktree.
pub fn names(root: &Path, search: &OsStr) -> Vec<String> {
    std::env::split_paths(search)
        .map(|entry| match entry.strip_prefix(root) {
            Ok(own) if own.as_os_str().is_empty() => ".".to_owned(),
            Ok(own) => own.display().to_string(),
            Err(_) => entry.display().to_string(),
        })
        .collect()
}

static AGENT_FOLDERS: std::sync::OnceLock<Vec<PathBuf>> = std::sync::OnceLock::new();

fn inherited() -> impl Iterator<Item = PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .collect::<Vec<_>>()
        .into_iter()
}

fn agent_folders() -> &'static [PathBuf] {
    AGENT_FOLDERS.get_or_init(|| {
        let names = [
            "CODEX_HOME",
            "CLAUDE_CONFIG_DIR",
            "GEMINI_CLI_HOME",
            "GROK_HOME",
        ];
        let mut homes: Vec<_> = names
            .into_iter()
            .filter_map(std::env::var_os)
            .map(PathBuf::from)
            .filter(|home| home.is_absolute() && home.parent().is_some())
            .collect();
        if let Some(home) = std::env::home_dir() {
            for name in [".codex", ".claude", ".gemini", ".grok", ".cursor"] {
                homes.push(home.join(name));
            }
        }
        inherited()
            .filter(|entry| {
                homes.iter().any(|home| entry.starts_with(home))
                    && !entry
                        .components()
                        .any(|part| part == std::path::Component::ParentDir)
            })
            .collect()
    })
}

fn folder_id(folder: &Path) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    Sha256::digest(folder.as_os_str().as_encoded_bytes()).into()
}

/// A restart drops the variables naming the agent. Hand on only fingerprints of its
/// search folders, because another process can read command arguments.
pub fn agent_search() -> Vec<[u8; 32]> {
    agent_folders().iter().map(|path| folder_id(path)).collect()
}

pub fn take_agent_search(ids: Vec<[u8; 32]>) {
    let entries = if ids.is_empty() {
        Vec::new()
    } else {
        inherited()
            .filter(|path| ids.contains(&folder_id(path)))
            .collect()
    };
    let _ = AGENT_FOLDERS.set(entries);
}

fn missing(root: &Path, entry: &Path) -> bool {
    entry.is_absolute()
        && !entry.starts_with(root)
        && std::fs::metadata(entry)
            .is_err_and(|why| matches!(why.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory))
}

#[cfg(test)]
mod tests {
    use super::{counted, for_tools, tidied};
    use std::path::{Path, PathBuf};

    fn tidy(root: &Path, entries: &[PathBuf]) -> Vec<PathBuf> {
        let search = std::env::join_paths(entries).unwrap();
        std::env::split_paths(&tidied(root, &search).unwrap()).collect()
    }

    #[test]
    fn repeated_empty_and_missing_entries_go_but_a_session_folder_stays() {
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
        assert_eq!(
            tidy(&root, &entries),
            [at(".codex/tmp/arg0/one"), at("b"), at("a")]
        );
    }

    #[test]
    fn a_key_leaves_out_the_folders_that_change_no_lookup() {
        let dir = tempfile::tempdir().unwrap();
        let top = crate::path::canonical(dir.path()).unwrap();
        let at = |name: &str| top.join(name);
        for name in ["tools", "empty/deeper", "note", "project/bin"] {
            std::fs::create_dir_all(at(name)).unwrap();
        }
        for file in ["tools/tool", "note/readme"] {
            std::fs::write(at(file), "").unwrap();
        }
        let kept = |entries: &[PathBuf]| -> Vec<PathBuf> {
            let search = std::env::join_paths(entries).unwrap();
            std::env::split_paths(&counted(&at("project"), &search)).collect()
        };
        let counts = [
            at("tools"),
            // A shell can read a file from there, though nobody can start it.
            at("note"),
            // The project's own folders, which a build can fill, and one that depends on where it
            // is asked from.
            at("project/bin"),
            at("project/gone"),
            PathBuf::from("bin"),
        ];
        assert_eq!(kept(&counts), counts);
        let mut all = counts.to_vec();
        all.insert(0, at("empty"));
        all.push(at("gone"));
        all.push(at("empty/../tools"));
        assert_eq!(kept(&all), counts);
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
        let own = |search: &Path| for_tools(dir.path(), search.into());
        assert!(
            own(&private).is_err(),
            "a tool must not get a private folder"
        );
        assert_eq!(
            own(Path::new("")),
            Ok("".into()),
            "nothing private is on it"
        );
    }

    #[cfg(all(test, unix))]
    mod unix {
        use std::path::PathBuf;

        /// The system starts no file that this user may not execute, so such a file neither hides a
        /// program in a private folder nor counts as one there.
        #[test]
        fn a_file_that_only_another_user_may_execute_is_passed_over() {
            use std::os::unix::fs::PermissionsExt;
            if rustix::process::geteuid().is_root() {
                return;
            }
            let dir = tempfile::tempdir().unwrap();
            let (hidden, kept) = (dir.path().join(".env/bin"), dir.path().join("bin"));
            let put = |folder: &PathBuf, mode: u32| {
                std::fs::create_dir_all(folder).unwrap();
                std::fs::write(folder.join("tool"), "").unwrap();
                let mode = std::fs::Permissions::from_mode(mode);
                std::fs::set_permissions(folder.join("tool"), mode).unwrap();
            };
            let found = |order: [&PathBuf; 2]| {
                let search = std::env::join_paths(order).unwrap();
                crate::search_path::hidden_program(dir.path(), dir.path(), &search, "tool")
            };
            // The owner may not execute it, others may.
            put(&kept, 0o601);
            put(&hidden, 0o755);
            assert_eq!(found([&kept, &hidden]), Some(hidden.clone()));
            put(&kept, 0o755);
            put(&hidden, 0o601);
            assert_eq!(found([&hidden, &kept]), None);
        }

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
