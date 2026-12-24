//! What a process of a group has above it.

use super::Task;
use fastgate_base::proc::{self, Climbed, Seen};
use std::collections::BTreeSet;

/// As [`proc::climb`], over this crate's reading of a process. A hidden process answers no.
pub(super) fn climb(
    pid: u32,
    look: impl FnMut(u32) -> Result<Seen<Task>, String>,
    found: impl Fn(u32, &Task) -> Option<bool>,
) -> Result<bool, String> {
    proc::climb(pid, look, link, found).map(Climbed::known)
}

/// Whether `pid` runs below `root`, for a caller that is about to signal it. A hidden process above
/// it is an error here: a no would leave `pid` running and say nothing.
pub(super) fn runs_below(
    pid: u32,
    root: u32,
    look: impl FnMut(u32) -> Result<Seen<Task>, String>,
) -> Result<bool, String> {
    match proc::climb(pid, look, link, below(root))? {
        Climbed::Answer(answer) => Ok(answer),
        Climbed::Hidden(at) => Err(format!(
            "process {at}, above process {pid}, is hidden, so nothing says whose they are"
        )),
    }
}

fn link(task: &Task) -> (u32, u64) {
    (task.parent, task.started)
}

/// Whether the process climbed from runs below `root`. Nothing runs above process 1, so a child of
/// it has its answer without a look at process 1, which can be hidden.
fn below(root: u32) -> impl Fn(u32, &Task) -> Option<bool> {
    move |_, task| match task.parent {
        parent if parent == root => Some(true),
        1 => Some(false),
        _ => None,
    }
}

/// Whether the process climbed from is, or runs below, the live process `leader` born at `started`.
pub(super) fn led_by(leader: u32, started: u64) -> impl Fn(u32, &Task) -> Option<bool> {
    move |pid, task| (pid == leader).then_some(!task.zombie && task.started == started)
}

/// Whether the process climbed from is one of `these`, or runs below one of them, short of `root`.
pub(super) fn among(these: &BTreeSet<u32>, root: u32) -> impl Fn(u32, &Task) -> Option<bool> {
    move |pid, task| {
        let end = (task.parent == root).then_some(false);
        these.contains(&pid).then_some(true).or(end)
    }
}

/// Whether the process climbed from, or one above it, runs in the process group `group`.
pub(super) fn grouped(group: u32) -> impl Fn(u32, &Task) -> Option<bool> {
    move |_, task| (task.group == group as i32).then_some(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: u32 = 10;

    /// A process as its parent, its group and its start.
    fn task(parent: u32, group: u32, started: u64) -> Task {
        let line = format!("1 (x) S {parent} {group} 1 0 0 0 0 0 0 0 0 0 0 0 0 0 1 0 {started}");
        Task::parse(line.as_bytes()).expect("a stat line")
    }

    /// The answer about process 30 when its parent, process 20, ends as soon as it is looked at.
    /// `after` holds the processes from then on.
    fn climbed(
        after: &[(u32, Task)],
        found: impl Fn(u32, &Task) -> Option<bool>,
    ) -> Result<bool, String> {
        let mut ended = false;
        let look = |pid| {
            ended |= pid == 20;
            let now = after.iter().find(|(at, _)| ended && *at == pid);
            let before = (!ended).then(|| task(20, 7, 5));
            Ok(now
                .map(|(_, task)| *task)
                .or(before)
                .map_or(Seen::Gone, Seen::Here))
        };
        climb(30, look, found)
    }

    #[test]
    fn a_parent_that_ends_during_the_walk_leaves_its_child_within_the_leaders_tree() {
        let led = |after: &[(u32, Task)]| climbed(after, led_by(ROOT, 2));
        let (first, leader) = ((1, task(0, 1, 0)), (ROOT, task(1, ROOT, 2)));
        let (child, adopted) = ((30, task(20, 7, 5)), (30, task(ROOT, 7, 5)));
        // Nothing ended.
        let parent = (20, task(ROOT, 7, 4));
        assert_eq!(led(&[child, parent, leader, first]), Ok(true));
        // The parent ended, or another process took its ID, or the kernel was taking it away.
        assert_eq!(led(&[adopted, leader, first]), Ok(true));
        for other in [task(1, 9, 8), task(1, 9, 5), task(0, 9, 4)] {
            let after = [adopted, (20, other), leader, first];
            assert_eq!(led(&after), Ok(true), "{other:?}");
        }
        // The leader ended too, and the child was handed to process 1.
        assert_eq!(led(&[(30, task(1, 7, 5)), first]), Ok(false));
        // An older process has the leader's ID.
        let other = (ROOT, task(1, ROOT, 1));
        assert_eq!(led(&[adopted, other, first]), Ok(false));
    }

    #[test]
    fn a_parent_that_ends_during_the_walk_leaves_its_child_in_the_groups_tree() {
        let grouped = |after: &[(u32, Task)]| climbed(after, grouped(ROOT));
        let first = (1, task(0, 1, 0));
        let (child, adopted) = ((30, task(20, 7, 5)), (30, task(15, 7, 5)));
        let member = task(1, ROOT, 3);
        assert_eq!(grouped(&[child, (20, member), first]), Ok(true));
        assert_eq!(grouped(&[adopted, (15, member), first]), Ok(true));
        for other in [task(1, 9, 8), task(1, 9, 5), task(0, 9, 4)] {
            let after = [adopted, (20, other), (15, member), first];
            assert_eq!(grouped(&after), Ok(true), "{other:?}");
        }
        let elsewhere = (20, task(1, 9, 4));
        assert_eq!(grouped(&[child, elsewhere, first]), Ok(false));
        assert_eq!(grouped(&[]), Ok(false));
        // A member took the parent's ID, and the child was handed to process 1.
        let orphan = (30, task(1, 7, 5));
        assert_eq!(grouped(&[orphan, (20, task(1, ROOT, 5)), first]), Ok(false));
    }

    #[test]
    fn a_process_under_a_hidden_one_is_an_error_to_who_would_signal_it() {
        let below = |hidden: u32| {
            runs_below(30, ROOT, |pid| {
                Ok(match pid {
                    _ if pid == hidden => Seen::Hidden,
                    30 => Seen::Here(task(20, 7, 5)),
                    20 => Seen::Here(task(ROOT, 7, 4)),
                    _ => Seen::Gone,
                })
            })
        };
        assert_eq!(below(0), Ok(true), "nothing is hidden");
        assert!(
            below(20).is_err_and(|why| why.contains("process 20, above process 30, is hidden"))
        );
        assert_eq!(below(30), Ok(false), "it is not ours to signal");
    }

    #[test]
    fn a_hidden_process_1_and_a_hidden_one_with_a_parents_old_id_are_no_error() {
        let elsewhere = |pid| match pid {
            30 => Ok(Seen::Here(task(20, 7, 5))),
            20 => Ok(Seen::Here(task(1, 7, 4))),
            _ => Ok(Seen::Hidden),
        };
        assert_eq!(runs_below(30, ROOT, elsewhere), Ok(false));
        assert_eq!(runs_below(30, 1, elsewhere), Ok(true));
        // The parent ended, its child was handed to the root, and a hidden process took its ID.
        let mut ended = false;
        let look = |pid| {
            ended |= pid == 20;
            Ok(match pid {
                30 => Seen::Here(task(if ended { ROOT } else { 20 }, 7, 5)),
                _ => Seen::Hidden,
            })
        };
        assert_eq!(runs_below(30, ROOT, look), Ok(true));
    }

    #[test]
    fn a_leader_that_is_process_1_of_its_container_has_a_tree_as_any_other() {
        let first = (1, task(0, 1, 3));
        for processes in [
            vec![(30, task(1, 30, 5)), first],
            vec![(30, task(20, 30, 5)), (20, task(1, 20, 4)), first],
        ] {
            assert_eq!(climbed(&processes, led_by(1, 3)), Ok(true));
            assert_eq!(climbed(&processes, grouped(1)), Ok(true));
            assert_eq!(climbed(&processes, led_by(1, 2)), Ok(false));
        }
    }
}
