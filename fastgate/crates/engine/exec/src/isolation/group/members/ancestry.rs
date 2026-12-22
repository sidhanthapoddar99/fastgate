//! What a process has above it, read one parent at a time while each of them may be ending.

use super::Task;
use std::collections::BTreeSet;

/// How many walks one question may take before it has no answer.
const WALKS: usize = 16;

/// How one walk up from a process ended.
#[derive(PartialEq)]
enum End {
    Answer(bool),
    /// An ancestor ended meanwhile: its ID names no process, or one that started after its child, or
    /// the walk came to one ID twice.
    Broken,
    /// An ancestor, by its ID and its start, that names parent 0.
    NoParent(u32, u64),
}

/// Climbs from `pid` through its parents, as `read` gives each, until `found` answers for one of
/// them. The top of the tree answers no. An ancestor that ends during a walk has left its children
/// to another one, so the walk begins again. An error when that goes on, never a no.
pub(super) fn climb(
    pid: u32,
    mut read: impl FnMut(u32) -> Result<Option<Task>, String>,
    found: impl Fn(u32, &Task) -> Option<bool>,
) -> Result<bool, String> {
    let mut ends = Vec::new();
    for _ in 0..WALKS {
        match walk(pid, &mut read, &found)? {
            End::Answer(answer) => return Ok(answer),
            end => ends.push(end),
        }
    }
    // The kernel names parent 0 for a moment while it takes a process off the table, and always for
    // one whose parent is outside this container. Only the second is there at every walk.
    ends.dedup();
    match ends[..] {
        [End::NoParent(..)] => Ok(false),
        _ => Err(format!("the parents of process {pid} kept ending")),
    }
}

/// One walk up from `pid`. A child of process 1 is the top of the tree only when a second read finds
/// the same process.
fn walk(
    pid: u32,
    read: &mut impl FnMut(u32) -> Result<Option<Task>, String>,
    found: &impl Fn(u32, &Task) -> Option<bool>,
) -> Result<End, String> {
    let (mut at, mut birth) = (pid, u64::MAX);
    let mut seen = BTreeSet::new();
    while seen.insert(at) {
        let task = match read(at)? {
            Some(task) if task.started <= birth => task,
            None if at == pid => return Ok(End::Answer(false)),
            _ => return Ok(End::Broken),
        };
        if let Some(answer) = found(at, &task) {
            return Ok(End::Answer(answer));
        }
        match task.parent {
            0 | 1 if at == pid => return Ok(End::Answer(false)),
            0 => return Ok(End::NoParent(at, task.started)),
            1 => {
                let again = read(at)?.map(|again| (again.parent, again.started));
                let top = again == Some((1, task.started));
                return Ok(if top { End::Answer(false) } else { End::Broken });
            }
            parent => (at, birth) = (parent, task.started),
        }
    }
    Ok(End::Broken)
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

    /// Whether process 30 runs below the root, by reads of a parent and a start.
    fn asked(reads: &[(u32, Option<(u32, u64)>)]) -> (Result<bool, String>, usize) {
        let tasks = reads.iter().map(|&(pid, found)| {
            let found = found.map(|(parent, started)| task(parent, 1, started));
            (pid, found)
        });
        climbed(&tasks.collect::<Vec<_>>(), super::below(ROOT))
    }

    fn below(
        pid: u32,
        root: u32,
        mut read: impl FnMut(u32) -> Result<Option<(u32, u64)>, String>,
    ) -> Result<bool, String> {
        let read = |pid| Ok(read(pid)?.map(|(parent, started)| task(parent, 1, started)));
        climb(pid, read, super::below(root))
    }

    #[test]
    fn a_parent_that_ends_during_the_walk_leaves_its_child_below_the_root() {
        let ended = [(30, Some((20, 5))), (20, None), (30, Some((ROOT, 5)))];
        assert_eq!(asked(&ended), (Ok(true), 3));
        // Another process took the ID of the parent that ended.
        let reused = [
            (30, Some((20, 5))),
            (20, Some((99, 8))),
            (30, Some((ROOT, 5))),
        ];
        assert_eq!(asked(&reused), (Ok(true), 3));
        // The kernel was taking the parent off the table when it was read.
        let leaving = [
            (30, Some((20, 5))),
            (20, Some((0, 2))),
            (30, Some((ROOT, 5))),
        ];
        assert_eq!(asked(&leaving), (Ok(true), 3));
    }

    #[test]
    fn an_id_that_another_process_took_during_the_walk_is_no_answer() {
        // The next owner of the ID is read as the top of the tree.
        let taken = [
            (30, Some((20, 5))),
            (20, Some((1, 2))),
            (20, Some((1, 9))),
            (30, Some((ROOT, 5))),
        ];
        assert_eq!(asked(&taken), (Ok(true), 4));
        // It is a child of the process that asks, born in the same tick.
        let circle = [
            (30, Some((20, 5))),
            (20, Some((30, 5))),
            (30, Some((ROOT, 5))),
        ];
        assert_eq!(asked(&circle), (Ok(true), 3));
    }

    #[test]
    fn a_process_that_ended_or_runs_elsewhere_is_not_below_the_root() {
        assert_eq!(asked(&[(30, None)]), (Ok(false), 1));
        let elsewhere = [(30, Some((20, 5))), (20, Some((1, 2))), (20, Some((1, 2)))];
        assert_eq!(asked(&elsewhere), (Ok(false), 3));
        let gone = [(30, Some((20, 5))), (20, None), (30, None)];
        assert_eq!(asked(&gone), (Ok(false), 3));
    }

    #[test]
    fn parents_that_keep_ending_give_no_answer() {
        let answer = below(30, ROOT, |pid| Ok((pid == 30).then_some((20, 5))));
        assert!(answer.is_err_and(|why| why.contains("kept ending")));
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

    #[test]
    fn parent_0_is_the_top_only_when_every_walk_ends_at_the_same_process() {
        // The parent of process 20 is outside the container.
        let (child, top) = ((30, Some((20, 5))), (20, Some((0, 2))));
        assert_eq!(asked(&[child, top].repeat(WALKS)), (Ok(false), 2 * WALKS));
        // One walk that ends elsewhere, at another start or at no process is no top.
        let others = [
            [(30, Some((21, 5))), (21, Some((0, 2)))],
            [child, (20, Some((0, 3)))],
            [child, (20, None)],
        ];
        for other in others {
            for place in [0, 7, WALKS - 1] {
                let mut walks = vec![[child, top]; WALKS];
                walks[place] = other;
                let (answer, _) = asked(walks.as_flattened());
                assert!(
                    answer.is_err_and(|why| why.contains("kept ending")),
                    "{other:?}"
                );
            }
        }
        // The process itself is read in one look, so its parent 0 needs no second one.
        assert_eq!(asked(&[(30, Some((0, 5)))]), (Ok(false), 1));
    }
}
