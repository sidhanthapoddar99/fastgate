//! Stopping a tracked tree. A polite stop asks each group, and each member outside the groups, to
//! end. A hard stop first freezes every group and member, then scans again until no new member
//! appears, so nothing can fork past the kill, and only then kills them all. A member is signalled
//! alone only after its ID is shown to still name it, so a reused ID never reaches other work.

#[cfg(any(target_os = "macos", test))]
use super::census::{self, Leader};
use super::source::{ProcSource, Read};
use super::tracker::Tracker;
#[cfg(any(target_os = "macos", test))]
use crate::capabilities::Proof;
#[cfg(any(target_os = "macos", test))]
use crate::isolation::handle::{Census, Swept};
#[cfg(any(target_os = "macos", test))]
use fastgate_base::process::Identity;

/// A signal a stop sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sig {
    Term,
    Stop,
    Kill,
}

/// Where a stop's signals go.
pub trait Signals {
    /// Sends `sig` to every process in group `group`. A group with no process left is no error.
    fn group(&self, group: u32, sig: Sig) -> Result<(), String>;
    /// Sends `sig` to the process `pid`. A process already gone is no error.
    fn process(&self, pid: u32, sig: Sig) -> Result<(), String>;
}

/// How many times a hard stop scans for members forked before the freeze reached their parents.
const FREEZE_ROUNDS: usize = 8;

/// Asks the tree to end: the terminate signal to each group, and to each member outside them.
pub fn polite(
    tracker: &Tracker,
    source: &dyn ProcSource,
    signals: &dyn Signals,
) -> Result<(), String> {
    send(tracker, source, signals, Sig::Term)
}

/// Freezes the tree, scans until nothing new appears, then kills every group and member. Every
/// signal is sent even when one fails; the first failure is returned.
pub fn hard(
    tracker: &mut Tracker,
    source: &dyn ProcSource,
    signals: &dyn Signals,
) -> Result<(), String> {
    let mut trouble = send(tracker, source, signals, Sig::Stop).err();
    for _ in 0..FREEZE_ROUNDS {
        match tracker.scan(source) {
            Ok(found) if found.is_empty() => break,
            Ok(_) => {
                if let Err(why) = send(tracker, source, signals, Sig::Stop) {
                    trouble.get_or_insert(why);
                }
            }
            Err(why) => {
                trouble.get_or_insert(why);
                break;
            }
        }
    }
    if let Err(why) = send(tracker, source, signals, Sig::Kill) {
        trouble.get_or_insert(why);
    }
    trouble.map_or(Ok(()), Err)
}

/// Ends what the dead `leader` of `session` left: the members that its own ledger `named`, and every
/// process in the session, unless that number is another's by now.
#[cfg(any(target_os = "macos", test))]
pub fn abandoned(
    leader: &Identity,
    session: u32,
    named: Vec<Identity>,
    source: &dyn ProcSource,
    signals: &dyn Signals,
) -> Result<Swept, String> {
    let own = !census::given_out_again(source, leader);
    let mut tracker = Tracker::new(session, own, std::process::id());
    tracker.scan(source)?;
    let mut found = tracker.unended();
    found.extend(named);
    if found.is_empty() {
        return census::presence(source, leader, session, Ok(None))
            .gone("the session's launcher runs")
            .map(|()| Swept::Gone(Proof::Observed));
    }
    let mut sweep = Tracker::new(session, own, std::process::id());
    for member in &found {
        if let Read::Live(now) = source.read(member.pid)
            && now.identity == *member
        {
            sweep.take(&now);
        }
    }
    hard(&mut sweep, source, signals)?;
    match census::census(&mut sweep, source, Leader::NONE) {
        Census::Empty(proof) => Ok(Swept::Gone(proof)),
        Census::Populated { .. } | Census::Unreadable(_) => Ok(Swept::Sent),
    }
}

/// Sends `sig` to every group of the tree and to every unended member outside them whose ID still
/// names it.
fn send(
    tracker: &Tracker,
    source: &dyn ProcSource,
    signals: &dyn Signals,
    sig: Sig,
) -> Result<(), String> {
    let mut trouble = None;
    for group in tracker.groups() {
        if let Err(why) = signals.group(*group, sig) {
            trouble.get_or_insert(why);
        }
    }
    for member in tracker.unended() {
        match source.read(member.pid) {
            Read::Live(now) if now.identity == member && !tracker.groups().contains(&now.group) => {
                if let Err(why) = signals.process(member.pid, sig) {
                    trouble.get_or_insert(why);
                }
            }
            Read::Unread(why) => {
                trouble.get_or_insert(why);
            }
            Read::Live(_) | Read::Exited | Read::Gone => {}
        }
    }
    trouble.map_or(Ok(()), Err)
}

/// The signals of this kernel, by group and by process ID.
#[derive(Debug, Clone, Copy, Default)]
pub struct Kernel;

impl Kernel {
    fn signal(sig: Sig) -> nix::sys::signal::Signal {
        match sig {
            Sig::Term => nix::sys::signal::Signal::SIGTERM,
            Sig::Stop => nix::sys::signal::Signal::SIGSTOP,
            Sig::Kill => nix::sys::signal::Signal::SIGKILL,
        }
    }
}

fn raw(id: u32) -> Result<nix::unistd::Pid, String> {
    i32::try_from(id)
        .ok()
        .filter(|id| *id > 1)
        .map(nix::unistd::Pid::from_raw)
        .ok_or_else(|| format!("{id} names no process a stop may reach"))
}

impl Signals for Kernel {
    fn group(&self, group: u32, sig: Sig) -> Result<(), String> {
        match nix::sys::signal::killpg(raw(group)?, Self::signal(sig)) {
            Ok(()) | Err(nix::errno::Errno::ESRCH) => Ok(()),
            Err(nix::errno::Errno::EPERM) => refused(group, &super::source::Native),
            Err(e) => Err(format!("process group {group}: {e}")),
        }
    }

    fn process(&self, pid: u32, sig: Sig) -> Result<(), String> {
        match nix::sys::signal::kill(raw(pid)?, Self::signal(sig)) {
            Ok(()) | Err(nix::errno::Errno::ESRCH) => Ok(()),
            Err(e) => Err(format!("process {pid}: {e}")),
        }
    }
}

/// What a group signal the kernel refused means. Darwin refuses to signal a group whose only
/// processes are zombies, such as a group whose exited leader is still held unreaped; that group
/// has nobody left to stop. A refusal while a member still runs, or cannot be read, is an error.
pub fn refused(group: u32, source: &dyn ProcSource) -> Result<(), String> {
    let refusal = || format!("process group {group}: the signal was refused");
    let members = source
        .group(group)
        .map_err(|why| format!("{}, and its members: {why}", refusal()))?;
    for pid in members {
        match source.read(pid) {
            Read::Exited | Read::Gone => {}
            Read::Live(_) => return Err(refusal()),
            Read::Unread(why) => return Err(format!("{}, and {why}", refusal())),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
