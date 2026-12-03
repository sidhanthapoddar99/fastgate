//! The narrow reading of calls that name no path of the file tree but could still let a run see
//! or change something outside it. Each is decided by how it ended.
//!
//! - `fanotify_init` makes a group that reports nothing until it is marked. A group made, or a
//!   call that failed, keeps the log. Every `fanotify_mark` refuses it, whatever its result,
//!   because a mark is how a group learns about files outside the run, and a failed mark still
//!   looked its path up.
//! - `clone` and `clone3` with a `CLONE_NEW` flag ask for a namespace, whose answer depends on the
//!   machine's policy and whose view of the tree the walk cannot share. Either refuses the log,
//!   whatever its result. A child started with `CLONE_UNTRACED` is invisible to strace, so the
//!   trace is incomplete.
//! - Sockets follow the rules in the socket module.

use super::{Outcome, socket};
use crate::Unkeyable;
use crate::trace::{Parsed, calls};

/// How the narrow log reads one call: the trace, the calling process, the call's name, its
/// arguments and its result.
pub(super) type Rule = fn(&mut Parsed, u32, &str, &[&str], &str) -> Option<()>;

/// The narrow rule for the call `name`, when it has one.
pub(super) fn rule(name: &str) -> Option<Rule> {
    Some(match name {
        "fanotify_init" => fanotify_init,
        "fanotify_mark" => fanotify_mark,
        "clone" | "clone3" => clone,
        "socket" | "socketpair" => socket::family,
        "bind" => socket::bind,
        "getsockname" => socket::named,
        "connect" => socket::connect,
        "sendto" => socket::send_to,
        "sendmsg" => socket::send_message,
        "sendmmsg" => socket::send_messages,
        "recvmsg" | "recvmmsg" => socket::receive,
        "accept" | "accept4" | "recvfrom" => socket::accept,
        _ => return None,
    })
}

fn fanotify_init(trace: &mut Parsed, _: u32, _: &str, _: &[&str], result: &str) -> Option<()> {
    if Outcome::parse(result)?.is_ok() {
        trace.questions.as_mut()?.groups += 1;
    }
    Some(())
}

fn fanotify_mark(trace: &mut Parsed, _: u32, name: &str, _: &[&str], _: &str) -> Option<()> {
    trace
        .faults
        .insert(Unkeyable::UnsupportedOperation(name.to_owned()));
    Some(())
}

fn clone(trace: &mut Parsed, pid: u32, name: &str, args: &[&str], result: &str) -> Option<()> {
    let has = |flag: &str| args.iter().any(|arg| arg.contains(flag));
    if has("CLONE_NEW") || has("CLONE_INTO_CGROUP") {
        trace.faults.insert(Unkeyable::UnsupportedOperation(format!(
            "{name} with a namespace flag"
        )));
    }
    if has("CLONE_UNTRACED") {
        let why = format!("{name} with CLONE_UNTRACED");
        if Outcome::parse(result).is_some_and(|outcome| outcome.is_ok()) {
            trace.incomplete_because(&why);
        } else {
            trace.faults.insert(Unkeyable::UnsupportedOperation(why));
        }
        return Some(());
    }
    calls::record(trace, pid, name, args, result)
}
