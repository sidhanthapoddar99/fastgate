//! The resolved worktree travels in private arguments to fastfastgate's own restarts and gate workers.
//!
//! `<pid>` is the process that resolved the name. A restart without the session's variables keeps
//! its process ID, so it takes the path as its own. A gate worker takes its supervisor's path,
//! because its supervisor passed it at launch.

use super::super::supervisor::fault;
use crate::frame::spec::Failure;
use fastgate_base::os_str::{Unit, ascii, ascii_units, from_units, to_units};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const HANDOFF: &str = "__gate-worktree";
const DISPLAY_HANDOFF: &str = "__display-term";

/// The encoded worktree this process hands on, once it resolved or took one.
static KEPT: OnceLock<OsString> = OnceLock::new();

/// The value is the resolver's process ID, a colon and the path's exact code units, so a path that
/// is not Unicode keeps its value.
fn value(pid: u32, path: &Path) -> OsString {
    let mut units: Vec<Unit> = ascii_units(&format!("{pid}:"));
    units.extend(to_units(path.as_os_str()));
    from_units(&units)
}

/// The process ID and the absolute path, or `None` for a value this module did not write.
fn parse(value: &OsStr) -> Option<(u32, PathBuf)> {
    let units = to_units(value);
    let colon_unit = ascii_units(":");
    let colon = units.iter().position(|unit| colon_unit[..] == [*unit])?;
    let pid = ascii(&units[..colon])?.parse().ok()?;
    let path = PathBuf::from(from_units(&units[colon + 1..]));
    path.is_absolute().then_some((pid, path))
}

/// The worktree this process must take instead of resolving its name.
pub(super) fn inherited(worker: bool) -> Result<Option<PathBuf>, Failure> {
    let (value, _, _) = invocation();
    take(value.as_deref(), worker, std::process::id())
}

/// The `(TERM, COLORTERM)` display hint handed across a self-restart, if present.
pub(crate) fn display_term() -> Option<(String, String)> {
    let (_, display, _) = invocation();
    let raw = display?;
    raw.to_str().map(fastgate_base::env::decode_display_term)
}

/// Hidden arguments carrying `(TERM, COLORTERM)` across one self-restart.
pub(crate) fn display_handoff_args(term: Option<&str>, colorterm: Option<&str>) -> Vec<OsString> {
    match fastgate_base::env::encode_display_term(term, colorterm) {
        Some(encoded) => vec![DISPLAY_HANDOFF.into(), encoded.into()],
        None => Vec::new(),
    }
}

fn invocation() -> (
    Option<OsString>,
    Option<OsString>,
    impl Iterator<Item = OsString>,
) {
    parse_invocation(std::env::args_os().skip(1))
}

fn parse_invocation(
    args: impl IntoIterator<Item = OsString>,
) -> (
    Option<OsString>,
    Option<OsString>,
    impl Iterator<Item = OsString>,
) {
    let mut args = args.into_iter().peekable();
    let mut worktree = None;
    let mut display = None;
    loop {
        if worktree.is_none() && args.next_if(|arg| arg == HANDOFF).is_some() {
            worktree = args.next();
        } else if display.is_none() && args.next_if(|arg| arg == DISPLAY_HANDOFF).is_some() {
            display = args.next();
        } else {
            break;
        }
    }
    (worktree, display, args)
}

/// The arguments after argv[0] and any private handoff pairs (worktree and display hint).
pub(crate) fn replay_args() -> impl Iterator<Item = OsString> {
    invocation().2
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
pub(crate) fn handoff_args() -> impl Iterator<Item = OsString> {
    KEPT.get()
        .into_iter()
        .flat_map(|value| [HANDOFF.into(), value.clone()])
}

pub(super) fn current_dir() -> Result<PathBuf, Failure> {
    std::env::current_dir()
        .map_err(|error| fault(format!("the current folder could not be read ({error})")))
}

#[cfg(test)]
mod tests {
    use super::{display_handoff_args, parse, parse_invocation, take, value};
    use fastgate_base::os_str::{NEVER_UNICODE, from_units, to_units};
    use std::ffi::{OsStr, OsString};
    use std::path::PathBuf;

    /// An absolute path on this platform, with `tail` after it.
    fn absolute(tail: &str) -> PathBuf {
        let mut path = OsString::from(std::env::temp_dir());
        path.push(tail);
        path.into()
    }

    #[test]
    fn the_value_holds_any_absolute_path_exactly() {
        for tail in ["/a/slot-1", "/a:b/new\nline", ""] {
            let path = absolute(tail);
            assert_eq!(parse(&value(7, &path)), Some((7, path.clone())), "{path:?}");
        }
        let mut units = to_units(absolute("/a/").as_os_str());
        units.push(NEVER_UNICODE);
        let odd = PathBuf::from(from_units(&units));
        assert!(odd.to_str().is_none(), "{odd:?}");
        assert_eq!(parse(&value(9, &odd)), Some((9, odd.clone())));
        let relative = format!("7:a{}relative", std::path::MAIN_SEPARATOR);
        for broken in ["", "/a", "7", "x:/a", &relative, "-1:/a"] {
            assert_eq!(parse(OsStr::new(broken)), None, "{broken:?}");
        }
        let mut wrong_pid = OsString::from("-1:");
        wrong_pid.push(absolute("/a"));
        assert_eq!(parse(&wrong_pid), None);
    }

    #[test]
    fn a_worker_takes_its_supervisors_worktree_or_refuses() {
        let path = absolute("/a/slot-1");
        let handed = value(7, &path);
        assert_eq!(take(Some(&handed), true, 8).ok(), Some(Some(path)));
        for missing in [None, Some(OsStr::new("garbage"))] {
            assert!(take(missing, true, 8).is_err(), "{missing:?}");
        }
    }

    #[test]
    fn another_process_takes_only_the_worktree_it_resolved_before_its_restart() {
        let path = absolute("/a/slot-1");
        let handed = value(7, &path);
        assert_eq!(take(Some(&handed), false, 7).ok(), Some(Some(path)));
        for (value, pid) in [(Some(handed.as_os_str()), 8), (None, 7)] {
            assert_eq!(take(value, false, pid).ok(), Some(None), "{value:?}");
        }
        assert_eq!(take(Some(OsStr::new("x")), false, 7).ok(), Some(None));
    }

    #[test]
    fn display_handoff_is_stripped_from_replay_args() {
        let mut argv: Vec<OsString> = vec!["__gate-worktree".into(), "7:/tmp/slot".into()];
        argv.extend(display_handoff_args(
            Some("xterm-256color"),
            Some("truecolor"),
        ));
        argv.extend(["run".into(), "rust".into()]);
        let (worktree, display, replay) = parse_invocation(argv);
        assert_eq!(worktree.as_deref(), Some(OsStr::new("7:/tmp/slot")));
        let decoded = display
            .as_deref()
            .and_then(OsStr::to_str)
            .map(fastgate_base::env::decode_display_term);
        assert_eq!(decoded, Some(("xterm-256color".into(), "truecolor".into())));
        let rest: Vec<OsString> = replay.collect();
        assert_eq!(rest, vec![OsString::from("run"), OsString::from("rust")]);
    }
}
