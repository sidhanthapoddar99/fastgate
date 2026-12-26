//! The resolved worktree travels in private arguments to fastgate's own restarts and gate workers.
//!
//! `<pid>` is the process that resolved the name. A restart without the session's variables keeps
//! its process ID, so it takes the path as its own. A gate worker takes its supervisor's path,
//! because its supervisor passed it at launch.

use super::super::supervisor::fault;
use crate::frame::spec::Failure;
use fastgate_base::os_str::{Unit, ascii, ascii_units, from_units, to_units};
use fastgate_base::starter::Starter;
use fastgate_lang_rust::pinned::Pinned;
use fastgate_lang_rust::toolchain;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const HANDOFF: &str = "__gate-worktree";
const DISPLAY_HANDOFF: &str = "__display-term";
const STARTER_HANDOFF: &str = "__started-by";
const RUST_HANDOFF: &str = "__rust";

/// What a process takes from the private pairs in front of its arguments.
#[derive(Default)]
struct Handed {
    worktree: Option<OsString>,
    display: Option<OsString>,
    starter: Option<OsString>,
    rust: Option<OsString>,
}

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
    let (handed, _) = invocation();
    take(handed.worktree.as_deref(), worker, std::process::id())
}

/// The `(TERM, COLORTERM)` display hint handed across a self-restart, if present.
pub(crate) fn display_term() -> Option<(String, String)> {
    let raw = invocation().0.display?;
    raw.to_str().map(fastgate_base::env::decode_display_term)
}

/// Hidden arguments carrying `(TERM, COLORTERM)` across one self-restart.
pub(crate) fn display_handoff_args(term: Option<&str>, colorterm: Option<&str>) -> Vec<OsString> {
    match fastgate_base::env::encode_display_term(term, colorterm) {
        Some(encoded) => vec![DISPLAY_HANDOFF.into(), encoded.into()],
        None => Vec::new(),
    }
}

/// Who started the command, as the process that started or restarted this one found it.
pub(crate) fn started_by() -> Option<Starter> {
    let (starter, folders) = serde_json::from_str(invocation().0.starter?.to_str()?).ok()?;
    fastgate_base::search_path::take_agent_search(folders);
    Some(starter)
}

/// Hidden arguments that tell who started the command. A restart loses the variables that an agent
/// set, and a worker runs under a service manager on some hosts.
pub(crate) fn starter_handoff_args() -> [OsString; 2] {
    let folders = fastgate_base::search_path::agent_search();
    let starter =
        serde_json::to_string(&(Starter::of_this_process(), folders)).expect("it serializes");
    [STARTER_HANDOFF.into(), starter.into()]
}

/// The answer to which Rust the project's commands use, once this process has it.
static RUST: OnceLock<Option<Pinned>> = OnceLock::new();

/// The project's pinned Rust with what it replaces, or `None` where the shell's stays, as this
/// process or the one that started or restarted it found it, else as `find` does. Asked once for a
/// whole run.
pub(crate) fn pinned_rust(find: impl FnOnce() -> Option<Pinned>) -> Option<&'static Pinned> {
    let handed = || take_rust(&invocation().0.rust?);
    RUST.get_or_init(|| handed().unwrap_or_else(find)).as_ref()
}

/// The handed answer, or `None` for a value [`rust_handoff_args`] did not write. What is known of the
/// compilers comes with it, so this process neither waits for one again nor asks it twice.
fn take_rust(value: &OsStr) -> Option<Option<Pinned>> {
    let (pinned, known) = serde_json::from_str(value.to_str()?).ok()?;
    toolchain::know(known);
    Some(pinned)
}

/// Hidden arguments that carry the answer of [`pinned_rust`]. A restart sets the variables that make
/// the pinned compiler the one in use, so nothing after it could tell what the shell had chosen.
pub(crate) fn rust_handoff_args() -> Vec<OsString> {
    let Some(pinned) = RUST.get() else {
        return Vec::new();
    };
    let known = serde_json::to_string(&(pinned, toolchain::known())).expect("it serializes");
    vec![RUST_HANDOFF.into(), known.into()]
}

fn invocation() -> (Handed, impl Iterator<Item = OsString>) {
    parse_invocation(std::env::args_os().skip(1))
}

fn parse_invocation(
    args: impl IntoIterator<Item = OsString>,
) -> (Handed, impl Iterator<Item = OsString>) {
    let mut args = args.into_iter().peekable();
    let mut handed = Handed::default();
    for _ in 0..4 {
        let pairs = [
            (HANDOFF, &mut handed.worktree),
            (DISPLAY_HANDOFF, &mut handed.display),
            (STARTER_HANDOFF, &mut handed.starter),
            (RUST_HANDOFF, &mut handed.rust),
        ];
        for (name, slot) in pairs {
            if slot.is_none() && args.next_if(|arg| arg == name).is_some() {
                *slot = args.next();
            }
        }
    }
    (handed, args)
}

/// The arguments after argv[0] and any private handoff pairs.
pub(crate) fn replay_args() -> impl Iterator<Item = OsString> {
    invocation().1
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
    use super::{
        display_handoff_args, parse, parse_invocation, starter_handoff_args, take, take_rust, value,
    };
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
    fn a_process_knows_what_another_one_learned_of_the_compilers() {
        let handed = r#"[null,{"late":["a question"],"homes":{"another":"/a/toolchain"}}]"#;
        let taken = take_rust(OsStr::new(handed));
        assert_eq!(taken, Some(None));
        let known = serde_json::to_string(&fastgate_lang_rust::toolchain::known()).unwrap();
        for part in [r#""a question""#, r#""another":"/a/toolchain""#] {
            assert!(known.contains(part), "{known}");
        }
        assert_eq!(take_rust(OsStr::new("null")), None);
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
    fn private_pairs_are_stripped_from_replay_args() {
        let mut argv: Vec<OsString> = vec!["__gate-worktree".into(), "7:/tmp/slot".into()];
        argv.extend(display_handoff_args(
            Some("xterm-256color"),
            Some("truecolor"),
        ));
        argv.extend(starter_handoff_args());
        argv.extend(["__rust".into(), "null".into()]);
        argv.extend(["run".into(), "rust".into()]);
        let (handed, replay) = parse_invocation(argv);
        assert!(handed.starter.is_some());
        assert_eq!(handed.rust.as_deref(), Some(OsStr::new("null")));
        assert_eq!(handed.worktree.as_deref(), Some(OsStr::new("7:/tmp/slot")));
        let decoded = handed
            .display
            .as_deref()
            .and_then(OsStr::to_str)
            .map(fastgate_base::env::decode_display_term);
        assert_eq!(decoded, Some(("xterm-256color".into(), "truecolor".into())));
        let rest: Vec<OsString> = replay.collect();
        assert_eq!(rest, vec![OsString::from("run"), OsString::from("rust")]);
    }
}
