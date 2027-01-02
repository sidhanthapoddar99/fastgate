//! What one process of a run hands the next in private arguments: a restart without the session's
//! variables, and each worker. Both run the same command line again, and neither could find these
//! answers by itself.

use fastgate_base::starter::Starter;
use fastgate_lang_rust::pinned::Pinned;
use fastgate_lang_rust::toolchain;
use std::ffi::{OsStr, OsString};
use std::sync::OnceLock;

const DISPLAY_HANDOFF: &str = "__display-term";
const STARTER_HANDOFF: &str = "__started-by";
const RUST_HANDOFF: &str = "__rust";

/// What a process takes from the private pairs in front of its arguments.
#[derive(Default)]
struct Handed {
    display: Option<OsString>,
    starter: Option<OsString>,
    rust: Option<OsString>,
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
    for _ in 0..3 {
        let pairs = [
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

#[cfg(test)]
mod tests {
    use super::{display_handoff_args, parse_invocation, starter_handoff_args, take_rust};
    use std::ffi::{OsStr, OsString};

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
    fn private_pairs_are_stripped_from_replay_args() {
        let mut argv = display_handoff_args(Some("xterm-256color"), Some("truecolor"));
        argv.extend(starter_handoff_args());
        argv.extend(["__rust".into(), "null".into()]);
        argv.extend(["run".into(), "rust".into()]);
        let (handed, replay) = parse_invocation(argv);
        assert!(handed.starter.is_some());
        assert_eq!(handed.rust.as_deref(), Some(OsStr::new("null")));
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
