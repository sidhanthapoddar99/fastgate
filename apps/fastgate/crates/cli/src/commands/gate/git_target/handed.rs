//! The worktree a gate's first process resolved, handed to each process that runs its command line
//! again, in `_FASTGATE_GIT_RESOLVED=<pid>:<path>`.
//!
//! `<pid>` is the process that resolved the name. A restart without the session's variables keeps
//! its process ID, so it takes the path as its own. A lane worker takes its supervisor's path,
//! because its supervisor set the variable on its launch. Any other process ignores the variable:
//! a fastgate that a test inside the gate starts inherits it, and resolves its own `--git` name.

use super::super::supervisor::fault;
use crate::frame::spec::Failure;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

pub(crate) const RESOLVED: &str = "_FASTGATE_GIT_RESOLVED";

/// The variable's value this process hands on, once it resolved or took a worktree.
static KEPT: OnceLock<OsString> = OnceLock::new();

fn value(pid: u32, path: &Path) -> OsString {
    let mut bytes = format!("{pid}:").into_bytes();
    bytes.extend_from_slice(path.as_os_str().as_bytes());
    OsString::from_vec(bytes)
}

/// The process ID and the absolute path, or `None` for a value this module did not write.
fn parse(value: &OsStr) -> Option<(u32, PathBuf)> {
    let bytes = value.as_bytes();
    let colon = bytes.iter().position(|byte| *byte == b':')?;
    let pid = std::str::from_utf8(&bytes[..colon]).ok()?.parse().ok()?;
    let path = PathBuf::from(OsStr::from_bytes(&bytes[colon + 1..]));
    path.is_absolute().then_some((pid, path))
}

/// The worktree this process must take instead of resolving its name.
pub(super) fn inherited(worker: bool) -> Result<Option<PathBuf>, Failure> {
    let value = std::env::var_os(RESOLVED);
    take(value.as_deref(), worker, std::process::id())
}

fn take(value: Option<&OsStr>, worker: bool, pid: u32) -> Result<Option<PathBuf>, Failure> {
    match value.and_then(parse) {
        Some((_, path)) if worker => Ok(Some(path)),
        Some((resolver, path)) if resolver == pid => Ok(Some(path)),
        None if worker => Err(fault(
            "the gate worker was started without the worktree its --git name resolved to",
        )),
        _ => Ok(None),
    }
}

/// Refuses a process that does not run in the resolved worktree, because it would select and run
/// another checkout than the one its gate locked.
pub(super) fn check_folder(path: &Path) -> Result<(), Failure> {
    let here = current_dir()?;
    if here != path {
        return Err(fault(format!(
            "this gate process runs in {}, but its --git name resolved to {}",
            here.display(),
            path.display()
        )));
    }
    Ok(())
}

pub(super) fn keep(path: &Path) {
    let _ = KEPT.set(value(std::process::id(), path));
}

/// Hands the resolved worktree to a command that runs this command line again.
pub(crate) fn carry(command: &mut Command) {
    if let Some(value) = KEPT.get() {
        command.env(RESOLVED, value);
    }
}

pub(super) fn current_dir() -> Result<PathBuf, Failure> {
    std::env::current_dir()
        .map_err(|error| fault(format!("the current folder could not be read ({error})")))
}

#[cfg(test)]
mod tests {
    use super::{parse, take, value};
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    #[test]
    fn the_value_holds_any_absolute_path_exactly() {
        for path in ["/a/slot-1", "/a:b/new\nline", "/"] {
            assert_eq!(parse(&value(7, Path::new(path))), Some((7, path.into())));
        }
        let odd = Path::new(OsStr::from_bytes(b"/a/\xff"));
        assert_eq!(parse(&value(9, odd)), Some((9, odd.to_owned())));
        for broken in ["", "/a", "7", "x:/a", "7:a/relative", "-1:/a"] {
            assert_eq!(parse(OsStr::new(broken)), None, "{broken:?}");
        }
    }

    #[test]
    fn a_worker_takes_its_supervisors_worktree_or_refuses() {
        let handed = value(7, Path::new("/a/slot-1"));
        let path = Some(PathBuf::from("/a/slot-1"));
        assert_eq!(take(Some(&handed), true, 8).ok(), Some(path));
        for missing in [None, Some(OsStr::new("garbage"))] {
            assert!(take(missing, true, 8).is_err(), "{missing:?}");
        }
    }

    #[test]
    fn another_process_takes_only_the_worktree_it_resolved_before_its_restart() {
        let handed = value(7, Path::new("/a/slot-1"));
        assert_eq!(
            take(Some(&handed), false, 7).ok(),
            Some(Some("/a/slot-1".into()))
        );
        for (value, pid) in [(Some(handed.as_os_str()), 8), (None, 7)] {
            assert_eq!(take(value, false, pid).ok(), Some(None), "{value:?}");
        }
        assert_eq!(take(Some(OsStr::new("x")), false, 7).ok(), Some(None));
    }
}
