//! Sockets in the narrow log. A closed launch's tree holds no socket it did not make. A Unix or IP
//! socket can reach outside the run only by addressing something, or by taking a descriptor from
//! another process. A socket of any other family, such as netlink or a packet socket, has the
//! kernel or the machine's traffic as its peer without any address, so making one refuses the
//! log. The log keeps the addresses the tree bound, and refuses:
//!
//! - a `connect`, `sendto` or `sendmsg` to an address the tree did not bind, whatever its result,
//!   because a refused or missing peer is an answer from outside the run too;
//! - a `sendmmsg`, whose addresses strace does not print at the recorder's string length;
//! - a `recvmsg` that carries `SCM_RIGHTS`, or whose control data strace did not print, and a
//!   `recvmmsg` that received anything, for the same reason;
//! - a `bind` of a family other than Unix, IPv4 and IPv6.
//!
//! A bound IP address with port 0 takes its real port from a later `getsockname`. A bound
//! wildcard address answers a loopback address of its own family. A Unix socket file is placed
//! by its path, against the calling process's working directory when it is relative, and its
//! `bind` is logged as a change at that path, like `mknod`.

mod address;

pub(super) use address::Address;

use super::{Act, Base, Follow, Outcome, Question, cwd, decode, normal};
use crate::Unkeyable;
use crate::trace::{Parsed, fields};
use address::{Socket, parse, reaches};
use std::path::PathBuf;

/// `socket` and `socketpair`: a socket made of a family whose peer needs no address refuses the
/// log. A call that failed made nothing.
pub(super) fn family(
    trace: &mut Parsed,
    _: u32,
    _: &str,
    args: &[&str],
    result: &str,
) -> Option<()> {
    let family = *args.first()?;
    if Outcome::parse(result)?.is_ok()
        && !matches!(family, "AF_UNIX" | "AF_LOCAL" | "AF_INET" | "AF_INET6")
    {
        trace.faults.insert(Unkeyable::Network);
    }
    Some(())
}

pub(super) fn bind(
    trace: &mut Parsed,
    pid: u32,
    _: &str,
    args: &[&str],
    result: &str,
) -> Option<()> {
    let outcome = Outcome::parse(result)?;
    let address = match parse(args.get(1)?)? {
        Socket::At(Address::File(path)) => {
            Address::File(socket_file(trace, pid, path, outcome.clone())?)
        }
        Socket::At(address) => address,
        Socket::Unnamed => return Some(()),
        Socket::Unknown => {
            if outcome.is_ok() {
                trace.faults.insert(Unkeyable::Network);
            }
            return Some(());
        }
    };
    if outcome.is_ok() && !matches!(address, Address::Ip { port: 0, .. }) {
        trace.questions.as_mut()?.bound.insert(address);
    }
    Some(())
}

/// Logs a Unix socket file's `bind` as a change at its path, and gives its absolute path.
fn socket_file(trace: &mut Parsed, pid: u32, path: PathBuf, outcome: Outcome) -> Option<PathBuf> {
    let base = if path.is_absolute() {
        Base::Root
    } else {
        Base::Cwd(cwd::current(trace, pid)?)
    };
    let file = normal(&base.directory().join(&path));
    let question = Question {
        order: trace.at as u64,
        pid,
        call: "bind",
        act: Act::Change,
        base,
        path,
        follow: Follow::NoFollow,
        flags: String::new(),
        outcome,
        kernel: None,
    };
    decode::admit(trace, question)?;
    Some(file)
}

/// `getsockname` gives the address a socket holds, which names the port a port-0 bind took.
pub(super) fn named(
    trace: &mut Parsed,
    _: u32,
    _: &str,
    args: &[&str],
    result: &str,
) -> Option<()> {
    if Outcome::parse(result)?.is_ok()
        && let Socket::At(address @ Address::Ip { .. }) = parse(args.get(1)?)?
    {
        trace.questions.as_mut()?.bound.insert(address);
    }
    Some(())
}

pub(super) fn connect(trace: &mut Parsed, pid: u32, _: &str, args: &[&str], _: &str) -> Option<()> {
    to(trace, pid, args.get(1)?)
}

pub(super) fn send_to(trace: &mut Parsed, pid: u32, _: &str, args: &[&str], _: &str) -> Option<()> {
    match *args.get(4)? {
        "NULL" => Some(()),
        address => to(trace, pid, address),
    }
}

pub(super) fn send_message(
    trace: &mut Parsed,
    pid: u32,
    _: &str,
    args: &[&str],
    _: &str,
) -> Option<()> {
    let header = args.get(1)?.strip_prefix('{')?.strip_suffix('}')?;
    let name = fields::split(header)?
        .into_iter()
        .find_map(|field| field.strip_prefix("msg_name="));
    match name {
        Some("NULL") => Some(()),
        Some(address) => to(trace, pid, address),
        None => {
            trace.faults.insert(Unkeyable::Network);
            Some(())
        }
    }
}

pub(super) fn send_messages(
    trace: &mut Parsed,
    _: u32,
    _: &str,
    _: &[&str],
    _: &str,
) -> Option<()> {
    trace.faults.insert(Unkeyable::UnsupportedOperation(
        "sendmmsg, whose addresses strace does not print".into(),
    ));
    Some(())
}

pub(super) fn receive(
    trace: &mut Parsed,
    _: u32,
    name: &str,
    args: &[&str],
    result: &str,
) -> Option<()> {
    if !Outcome::parse(result)?.is_ok() {
        return Some(());
    }
    let why = if name == "recvmmsg" {
        (result != "0").then_some("recvmmsg, whose messages strace does not print")
    } else {
        let header = args.get(1)?;
        if header.contains("SCM_RIGHTS") {
            Some("descriptor passing")
        } else {
            hidden_control(header).then_some("recvmsg control data strace did not print")
        }
    };
    if let Some(why) = why {
        trace
            .faults
            .insert(Unkeyable::UnsupportedOperation(why.into()));
    }
    Some(())
}

/// `accept`, `accept4` and `recvfrom` read from a socket the tree made.
pub(super) fn accept(_: &mut Parsed, _: u32, _: &str, _: &[&str], _: &str) -> Option<()> {
    Some(())
}

/// Whether a received message header has control data that strace did not decode in full. A
/// header strace could not read at all, printed as an address, hides its control data too.
fn hidden_control(header: &str) -> bool {
    !header.starts_with('{')
        || header
            .split_once("msg_control=")
            .is_some_and(|(_, rest)| !rest.starts_with("[{") || header.contains(", ...]"))
}

/// Refuses a message to `text` unless the tree bound that address.
fn to(trace: &mut Parsed, pid: u32, text: &str) -> Option<()> {
    let destination = match parse(text)? {
        Socket::At(Address::File(path)) if path.is_relative() => {
            cwd::current(trace, pid).map(|directory| Address::File(normal(&directory.join(path))))
        }
        Socket::At(address) => Some(address),
        Socket::Unnamed | Socket::Unknown => None,
    };
    let bound = destination.is_some_and(|address| {
        trace
            .questions
            .as_ref()
            .is_some_and(|asked| reaches(&asked.bound, &address))
    });
    if !bound {
        trace.faults.insert(Unkeyable::Network);
    }
    Some(())
}
