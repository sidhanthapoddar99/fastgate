//! Candidate paths for the executable lookup, in search order, and the file a bare helper name
//! starts.

use std::{
    ffi::{OsStr, OsString},
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};

/// Write a fixture program from a child. A concurrent fork in the test
/// process could otherwise inherit a writable descriptor until its exec,
/// so starting this file immediately can fail with ETXTBSY.
#[cfg(all(unix, feature = "test-tools"))]
pub fn write_for_test(path: &Path, text: &str, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let mut write = std::process::Command::new("sh");
    write.args(["-c", r#"printf %s "$1" > "$2""#, "sh", text]);
    let written = crate::launch::status(write.arg(path)).unwrap();
    assert!(written.success());
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

/// The file the system's own search starts for the bare helper name `name` under this process's
/// `PATH`, looked up once per process for each name and `PATH`. Starting that file spares the
/// failed start the system makes in every `PATH` folder before it, on each start. The name comes
/// back as given when [`searched`] finds nothing, so the system searches as before and any error
/// is its own.
///
/// Only for a helper whose identity no pass is keyed by, such as git: a found file is kept for the
/// life of the process, and a keyed tool must be looked up at each start so a toolchain that
/// changes during a run is seen.
pub fn program(name: &str) -> OsString {
    static FOUND: Mutex<Vec<(String, OsString, Option<PathBuf>)>> = Mutex::new(Vec::new());
    let Some(search) = std::env::var_os("PATH") else {
        return name.into();
    };
    let mut found = crate::sync::lock(&FOUND);
    let known = found
        .iter()
        .find(|(known, path, _)| known == name && *path == search);
    let file = match known {
        Some((_, _, file)) => file.clone(),
        None => {
            let file = searched(&search, name);
            found.push((name.to_owned(), search, file.clone()));
            file
        }
    };
    file.map_or_else(|| name.into(), PathBuf::into_os_string)
}

/// The file `execvp` starts for `name` under `search`: the first entry that is a regular file this
/// process may execute. The system goes past a missing entry, a folder and a file it may not run,
/// as this does. `None` when the answer could differ from the system's: a name with a slash, a
/// relative or empty entry (which the system reads from the child's own folder), an entry that
/// cannot be read for another reason, or a name found nowhere. Unix only; elsewhere the system's
/// search has other rules, so it is always `None`.
pub fn searched(search: &OsStr, name: &str) -> Option<PathBuf> {
    if !cfg!(unix) || name.is_empty() || name.contains('/') || relative_entry(search) {
        return None;
    }
    for dir in std::env::split_paths(search) {
        let path = dir.join(name);
        match fs::metadata(&path) {
            Ok(metadata) if metadata.is_file() && may_execute(&path) => return Some(path),
            Ok(_) => {}
            Err(e) if passed_over(e.kind()) => {}
            Err(_) => return None,
        }
    }
    None
}

/// The errors on which the system's search goes on to the next folder.
pub fn passed_over(kind: std::io::ErrorKind) -> bool {
    use std::io::ErrorKind::{NotADirectory, NotFound, PermissionDenied};
    matches!(kind, NotFound | NotADirectory | PermissionDenied)
}

/// Whether this process's effective user may execute `path`, as the kernel decides it for a start,
/// mount options included.
#[cfg(unix)]
fn may_execute(path: &Path) -> bool {
    use rustix::fs::{Access, AtFlags, CWD, accessat};
    accessat(CWD, path, Access::EXEC_OK, AtFlags::EACCESS).is_ok()
}

#[cfg(not(unix))]
fn may_execute(_: &Path) -> bool {
    false
}

pub fn candidates<'a>(
    cwd: &'a Path,
    search: &'a OsStr,
    name: &'a str,
) -> impl Iterator<Item = PathBuf> + 'a {
    let direct = name.contains('/') || (cfg!(windows) && name.contains('\\'));
    let entries = (!direct).then(|| std::env::split_paths(search));
    let searched = entries
        .into_iter()
        .flatten()
        .map(move |dir| cwd.join(dir).join(name));
    direct
        .then(|| cwd.join(name))
        .into_iter()
        .chain(searched)
        .map(|path| {
            if cfg!(windows) && path.extension().is_none() {
                path.with_extension(std::env::consts::EXE_EXTENSION)
            } else {
                path
            }
        })
}

/// The first executable candidate for `name` on the target's search path, from its working
/// folder. Look again each time so a changed program can change a pass key.
pub fn which(cwd: &Path, search: &OsStr, name: &str) -> Option<PathBuf> {
    candidates(cwd, search, name).find(|path| is_executable(path))
}

/// Whether `search` has an entry that leads from the folder a program starts in, such as `bin`,
/// `.` or an empty one, so the same name can find another program from another folder.
pub fn relative_entry(search: &OsStr) -> bool {
    std::env::split_paths(search).any(|dir| dir.is_relative())
}

/// Whether the system's search goes past `path` because no program is there. It asks what every
/// start asks and opens nothing, so it may be asked of a folder fastgate never opens.
pub fn passed_by(path: &Path) -> bool {
    match fs::metadata(path) {
        Ok(metadata) => !(metadata.is_file() && native(path)),
        Err(e) => passed_over(e.kind()),
    }
}

/// Whether this process could start `path`. A file that only another user may execute is not one,
/// because the system's search goes past it too.
pub fn is_executable(path: &Path) -> bool {
    path.is_file() && native(path)
}

#[cfg(unix)]
fn native(path: &Path) -> bool {
    may_execute(path)
}

#[cfg(windows)]
fn native(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case(std::env::consts::EXE_EXTENSION))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::process::Command;

    /// Folders that hold, in order: nothing, a folder named `tool`, a `tool` no one may run, then
    /// two programs named `tool`, `echo` first. Links to system programs, so no test thread can
    /// hold one open for writing while another starts it.
    fn search(root: &Path) -> (OsString, PathBuf) {
        let dirs: Vec<PathBuf> = (0..5).map(|i| root.join(format!("d{i}"))).collect();
        for dir in &dirs[1..] {
            fs::create_dir(dir).unwrap();
        }
        fs::create_dir(dirs[1].join("tool")).unwrap();
        fs::write(dirs[2].join("tool"), "#!/bin/sh\necho two\n").unwrap();
        fs::set_permissions(dirs[2].join("tool"), fs::Permissions::from_mode(0o644)).unwrap();
        // A script, not a link to /bin/echo: a multi-call coreutils picks its job by the name it is run as.
        fs::write(dirs[3].join("tool"), "#!/bin/sh\necho \"$@\"\n").unwrap();
        fs::set_permissions(dirs[3].join("tool"), fs::Permissions::from_mode(0o755)).unwrap();
        symlink("/bin/sh", dirs[4].join("tool")).unwrap();
        (std::env::join_paths(&dirs).unwrap(), dirs[3].join("tool"))
    }

    #[test]
    fn which_takes_the_first_candidate_that_can_run() {
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path();
        let (path, echo) = search(cwd);
        assert_eq!(which(cwd, &path, "tool"), Some(echo.clone()));
        assert_eq!(which(cwd, OsStr::new("d2:d3:d4"), "tool"), Some(echo));
        assert_eq!(which(cwd, &path, "d4/tool"), Some(cwd.join("d4/tool")));
        assert_eq!(which(cwd, &path, "d2/tool"), None);
    }

    #[test]
    fn the_search_finds_the_file_the_system_starts() {
        let root = tempfile::tempdir().unwrap();
        let (path, echo) = search(root.path());
        assert_eq!(searched(&path, "tool"), Some(echo));
        let said = Command::new("tool")
            .arg("three")
            .env("PATH", &path)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&said.stdout), "three\n");
    }

    #[test]
    fn a_name_the_system_could_find_otherwise_is_left_to_it() {
        let root = tempfile::tempdir().unwrap();
        let (path, _) = search(root.path());
        let mut relative = OsString::from("bin:");
        relative.push(&path);
        assert_eq!(searched(&relative, "tool"), None, "a relative entry");
        let mut empty = path.clone();
        empty.push("::/bin");
        assert_eq!(searched(&empty, "tool"), None, "an empty entry");
        assert_eq!(searched(&path, "d3/tool"), None, "a name with a slash");
        assert_eq!(searched(&path, "missing"), None, "found nowhere");
        assert_eq!(
            program("fastgate-no-such-helper"),
            "fastgate-no-such-helper"
        );
    }
}
