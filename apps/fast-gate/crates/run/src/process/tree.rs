//! A target's process tree when the guard is off and no cgroup holds it. fast-gate becomes a child
//! subreaper, so a process its children leave behind is re-parented to fast-gate instead of to
//! init, and the tree can still be found by walking `/proc` from fast-gate's own ID.
//!
//! While a target's tree is looked at, fast-gate starts no process of its own beside it: `git`
//! runs before the targets and after them. So a target's tree is every live descendant of
//! fast-gate, whatever its process group, because a process can join fast-gate's own group and
//! must not escape by it. A process table that cannot be read whole gives no answer, never an
//! empty tree.

use nix::sys::signal::{Signal, kill};
use nix::sys::wait::{WaitPidFlag, waitpid};
use nix::unistd::Pid;
use std::collections::{BTreeMap, BTreeSet};

/// Makes fast-gate the reaper of every process its children leave behind.
pub fn become_subreaper() -> Result<(), String> {
    nix::sys::prctl::set_child_subreaper(true)
        .map_err(|e| format!("fast-gate could not become a child subreaper: {e}"))
}

/// One process as `/proc/<pid>/stat` gives it.
struct Proc {
    parent: i32,
    group: i32,
    zombie: bool,
}

/// Every live process of the targets' trees, or why the process table could not be read.
pub fn leftovers() -> Result<Vec<i32>, String> {
    let (own, procs) = scan()?;
    Ok(descendants(own, &procs)
        .into_iter()
        .filter(|p| procs.get(p).is_some_and(|x| !x.zombie))
        .collect())
}

/// Kills every live process of the targets' trees, pass after pass, because a process can start
/// another while the pass before kills it; then reaps those that were fast-gate's own children.
/// `Ok(true)` once a scan finds none left, `Ok(false)` when some outlive the wait, or why the
/// process table could not be read.
pub fn kill_all() -> Result<bool, String> {
    let mut unreadable = None;
    let gone = super::scope::wait(std::time::Duration::from_secs(5), || {
        reap();
        match leftovers() {
            Ok(left) if left.is_empty() => true,
            Ok(left) => {
                for pid in left {
                    let _ = kill(Pid::from_raw(pid), Signal::SIGKILL);
                }
                false
            }
            Err(why) => {
                unreadable = Some(why);
                true
            }
        }
    });
    match unreadable {
        Some(why) => Err(why),
        None => Ok(gone),
    }
}

/// Reaps the targets' processes that ended as fast-gate's own children, so none stays a zombie.
/// Only those outside fast-gate's process group: a child another thread waits for is left to it.
/// A zombie left this way has ended, so no scan counts it.
pub fn reap() {
    let Ok((own, procs)) = scan() else {
        return;
    };
    let group = own_group(&procs, own);
    for (pid, p) in &procs {
        if p.parent == own && p.zombie && p.group != group {
            let _ = waitpid(Pid::from_raw(*pid), Some(WaitPidFlag::WNOHANG));
        }
    }
}

fn own_group(procs: &BTreeMap<i32, Proc>, own: i32) -> i32 {
    procs.get(&own).map_or(own, |p| p.group)
}

/// Every process in `/proc`. A process that ended between the listing and the read is left out,
/// because it is gone; any other failure, a listing or a stat that cannot be read, is an error.
fn scan() -> Result<(i32, BTreeMap<i32, Proc>), String> {
    let own = std::process::id() as i32;
    let mut procs = BTreeMap::new();
    let listing =
        std::fs::read_dir("/proc").map_err(|e| format!("/proc could not be listed: {e}"))?;
    for entry in listing {
        let entry = entry.map_err(|e| format!("/proc could not be listed: {e}"))?;
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<i32>().ok())
        else {
            continue;
        };
        if let Some(p) = read_proc(&entry.path().join("stat"))? {
            procs.insert(pid, p);
        }
    }
    Ok((own, procs))
}

/// One process's stat, `None` when the process has already ended.
fn read_proc(path: &std::path::Path) -> Result<Option<Proc>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => parse_stat(&text)
            .map(Some)
            .ok_or_else(|| format!("{} could not be read: {text:?}", path.display())),
        Err(e) if gone(&e) => Ok(None),
        Err(e) => Err(format!("{} could not be read: {e}", path.display())),
    }
}

/// Whether a read failed because the process ended: its folder is gone, or the kernel says no
/// such process.
fn gone(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::NotFound
        || e.raw_os_error() == Some(nix::errno::Errno::ESRCH as i32)
}

/// The fields after the command name, which may hold spaces and parentheses, so the text is cut at
/// the last `)`: state, parent, process group.
fn parse_stat(text: &str) -> Option<Proc> {
    let rest = &text[text.rfind(')')? + 1..];
    let mut f = rest.split_whitespace();
    let state = f.next()?;
    Some(Proc {
        parent: f.next()?.parse().ok()?,
        group: f.next()?.parse().ok()?,
        zombie: state == "Z",
    })
}

fn descendants(root: i32, procs: &BTreeMap<i32, Proc>) -> BTreeSet<i32> {
    let mut found = BTreeSet::new();
    let mut frontier = vec![root];
    while let Some(parent) = frontier.pop() {
        for (pid, p) in procs {
            if p.parent == parent && found.insert(*pid) {
                frontier.push(*pid);
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stat_line_with_spaces_and_parens_in_its_name_parses() {
        let p = parse_stat("123 (a (b) c) S 7 99 99 0").expect("parses");
        assert_eq!((p.parent, p.group, p.zombie), (7, 99, false));
        assert!(parse_stat("123 (x) Z 1 5 5").expect("parses").zombie);
    }

    #[test]
    fn a_stat_that_cannot_be_read_is_an_error_and_one_that_is_gone_is_not() {
        let dir = tempfile::tempdir().expect("temp");
        let bad = dir.path().join("stat");
        std::fs::write(&bad, "garbage").expect("write");
        assert!(read_proc(&bad).is_err(), "an unreadable stat is no answer");
        assert!(
            read_proc(dir.path()).is_err(),
            "a stat that is a folder is no answer"
        );
        assert_eq!(
            read_proc(&dir.path().join("gone")).map(|p| p.is_none()),
            Ok(true)
        );
    }

    #[test]
    fn descendants_follow_every_generation() {
        let p = |parent| Proc {
            parent,
            group: 0,
            zombie: false,
        };
        let procs = BTreeMap::from([(2, p(1)), (3, p(2)), (4, p(3)), (9, p(8))]);
        assert_eq!(descendants(1, &procs), BTreeSet::from([2, 3, 4]));
    }
}
