//! What a process of a group has above it.

use super::Task;
use fastgate_base::proc;

/// As [`proc::climb`], over this crate's reading of a process.
pub(super) fn climb(
    pid: u32,
    read: impl FnMut(u32) -> Result<Option<Task>, String>,
    found: impl Fn(u32, &Task) -> Option<bool>,
) -> Result<bool, String> {
    proc::climb(pid, read, |task| (task.parent, task.started), found)
}

/// Whether the process climbed from runs below `root`.
pub(super) fn below(root: u32) -> impl Fn(u32, &Task) -> Option<bool> {
    move |_, task| (task.parent == root).then_some(true)
}

/// Whether the process climbed from is, or runs below, the live process `leader` born at `started`.
pub(super) fn led_by(leader: u32, started: u64) -> impl Fn(u32, &Task) -> Option<bool> {
    move |pid, task| (pid == leader).then_some(!task.zombie && task.started == started)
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

    /// The answer about process 30 when each read finds the next of `reads`, and how many it took.
    fn climbed(
        reads: &[(u32, Option<Task>)],
        found: impl Fn(u32, &Task) -> Option<bool>,
    ) -> (Result<bool, String>, usize) {
        let mut taken = 0;
        let answer = climb(
            30,
            |pid| {
                let (expected, found) = reads[taken];
                assert_eq!(pid, expected, "read {taken}");
                taken += 1;
                Ok(found)
            },
            found,
        );
        (answer, taken)
    }

    #[test]
    fn a_parent_that_ends_during_the_walk_leaves_its_child_within_the_leaders_tree() {
        let led = |reads: &[(u32, Option<Task>)]| climbed(reads, led_by(ROOT, 2));
        let (child, adopted) = (Some(task(20, 7, 5)), Some(task(ROOT, 7, 5)));
        let leader = Some(task(1, ROOT, 2));
        let whole = [(30, child), (20, Some(task(ROOT, 7, 4))), (ROOT, leader)];
        assert_eq!(led(&whole), (Ok(true), 3));
        // The parent ended, or another process took its ID, or the kernel was taking it away.
        for parent in [None, Some(task(1, 9, 8)), Some(task(0, 9, 4))] {
            let reads = [(30, child), (20, parent), (30, adopted), (ROOT, leader)];
            assert_eq!(led(&reads), (Ok(true), 4), "{parent:?}");
        }
        // The leader itself ended, and its child was handed to process 1.
        let orphan = [(30, adopted), (ROOT, None), (30, Some(task(1, 7, 5)))];
        assert_eq!(led(&orphan), (Ok(false), 3));
        // An older process has the leader's ID.
        let other = [(30, adopted), (ROOT, Some(task(1, ROOT, 1)))];
        assert_eq!(led(&other), (Ok(false), 2));
    }

    #[test]
    fn a_parent_that_ends_during_the_walk_leaves_its_child_in_the_groups_tree() {
        let grouped = |reads: &[(u32, Option<Task>)]| climbed(reads, grouped(ROOT));
        let (child, adopted) = (Some(task(20, 7, 5)), Some(task(15, 7, 5)));
        let member = Some(task(1, ROOT, 3));
        assert_eq!(grouped(&[(30, child), (20, member)]), (Ok(true), 2));
        for parent in [None, Some(task(1, 9, 8)), Some(task(0, 9, 4))] {
            let reads = [(30, child), (20, parent), (30, adopted), (15, member)];
            assert_eq!(grouped(&reads), (Ok(true), 4), "{parent:?}");
        }
        let elsewhere = Some(task(1, 9, 4));
        let outside = [(30, child), (20, elsewhere), (20, elsewhere)];
        assert_eq!(grouped(&outside), (Ok(false), 3));
        assert_eq!(grouped(&[(30, None)]), (Ok(false), 1));
    }
}
