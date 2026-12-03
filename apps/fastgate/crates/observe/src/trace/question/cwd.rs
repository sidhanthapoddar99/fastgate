//! The working directory of each traced process, which a relative path with no directory
//! descriptor starts from. Processes made with `CLONE_FS` share one, so a change by any of them
//! moves it for all.
//!
//! A child's first lines are held until its parent's `clone` returns, so they are read after
//! later lines of the processes it shares with. A move and a lookup of one group read out of
//! stream order could each have seen the other's directory, so the log refuses them.

use crate::trace::Parsed;
use std::{collections::BTreeMap, path::PathBuf};

const OUT_OF_ORDER: &str = "a working directory change read out of stream order";

/// By group of processes that share a working directory, the stream position of the latest
/// change of it and of the latest lookup against the log's record of it.
#[derive(Default)]
pub(super) struct Clock {
    moved: BTreeMap<u32, usize>,
    used: BTreeMap<u32, usize>,
}

/// The working directory `pid` resolves a relative path against, when the log knows it.
pub(super) fn current(trace: &mut Parsed, pid: u32) -> Option<PathBuf> {
    settled(trace, pid)?;
    if let Some(group) = trace.shared_cwd.group(pid) {
        let at = trace.at;
        let clock = &mut trace.questions.as_mut()?.clock;
        if clock.moved.get(&group).is_some_and(|&moved| moved > at) {
            trace.incomplete_because(OUT_OF_ORDER);
            return None;
        }
        let used = clock.used.entry(group).or_default();
        *used = (*used).max(at);
    }
    trace.cwd.get(&pid).cloned()
}

/// Refuses a relative path while a process sharing the working directory has a `chdir` or
/// `fchdir` in flight, because the kernel could have resolved it against either directory.
pub(super) fn settled(trace: &mut Parsed, pid: u32) -> Option<()> {
    if trace
        .shared_cwd
        .peers(pid)
        .any(|peer| changing(trace, peer))
    {
        trace.incomplete_because(
            "a relative path while another thread changed the working directory",
        );
        return None;
    }
    Some(())
}

/// Whether `pid` has a `chdir` or `fchdir` in flight.
pub(super) fn changing(trace: &Parsed, pid: u32) -> bool {
    trace
        .pending
        .get(&pid)
        .is_some_and(|call| call.head.starts_with("chdir(") || call.head.starts_with("fchdir("))
}

/// Moves the working directory of `pid` and of every process sharing it to `to`, or forgets it
/// when the new directory has no name. A call another sharer has in flight could have started
/// from either directory, so the trace is then incomplete.
pub(super) fn changed(trace: &mut Parsed, pid: u32, to: Option<PathBuf>) {
    let peers: Vec<u32> = trace.shared_cwd.peers(pid).collect();
    if peers.iter().any(|peer| trace.pending.contains_key(peer)) {
        trace.incomplete_because(
            "a working directory change while another thread's call was in flight",
        );
    }
    moved(trace, pid);
    for member in std::iter::once(pid).chain(peers) {
        match &to {
            Some(path) => {
                trace.cwd.insert(member, path.clone());
            }
            None => {
                trace.cwd.remove(&member);
            }
        }
    }
}

/// Notes a change of the working directory `pid` shares, which a lookup of its group read
/// earlier but made later could not have seen.
fn moved(trace: &mut Parsed, pid: u32) {
    let Some(group) = trace.shared_cwd.group(pid) else {
        return;
    };
    let at = trace.at;
    let Some(asked) = trace.questions.as_mut() else {
        return;
    };
    let late = asked.clock.used.get(&group).is_some_and(|&used| used > at);
    let moved = asked.clock.moved.entry(group).or_default();
    *moved = (*moved).max(at);
    if late {
        trace.incomplete_because(OUT_OF_ORDER);
    }
}
