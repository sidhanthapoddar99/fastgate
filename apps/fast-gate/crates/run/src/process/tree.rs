//! A target's process tree when the guard is off and no cgroup holds it. fast-gate becomes a child
//! subreaper, so a process its children leave behind is re-parented to fast-gate instead of to
//! init, and the tree can still be found by walking `/proc` from fast-gate's own ID.
//!
//! Every child starts in a process group of its own, and a test runner may make more, so a
//! target's tree is every live descendant whose process group is not fast-gate's own. A process in
//! fast-gate's group, such as the `git` it runs beside the targets, is not part of any tree.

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

/// Every live process of the targets' trees.
pub fn leftovers() -> Vec<i32> {
    let (own, procs) = scan();
    let group = own_group(&procs, own);
    descendants(own, &procs)
        .into_iter()
        .filter(|p| procs.get(p).is_some_and(|x| !x.zombie && x.group != group))
        .collect()
}

/// Kills every live process of the targets' trees, then reaps those that were fast-gate's own
/// children. Whether none is left.
pub fn kill_all() -> bool {
    for pid in leftovers() {
        let _ = kill(Pid::from_raw(pid), Signal::SIGKILL);
    }
    super::scope::wait(std::time::Duration::from_secs(5), || {
        reap();
        leftovers().is_empty()
    })
}

/// Reaps the targets' processes that ended as fast-gate's own children, so none stays a zombie.
/// Only those outside fast-gate's process group: a child another thread waits for is left to it.
pub fn reap() {
    let (own, procs) = scan();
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

fn scan() -> (i32, BTreeMap<i32, Proc>) {
    let own = std::process::id() as i32;
    let mut procs = BTreeMap::new();
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<i32>().ok())
        else {
            continue;
        };
        if let Some(p) = std::fs::read_to_string(entry.path().join("stat"))
            .ok()
            .and_then(|s| parse_stat(&s))
        {
            procs.insert(pid, p);
        }
    }
    (own, procs)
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
