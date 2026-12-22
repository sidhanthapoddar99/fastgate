//! Whether one process descends from another, read one parent at a time while both may be ending.

use super::task_of;
use std::collections::BTreeSet;

/// How many ancestors may end during one question before it has no answer.
const WALKS: usize = 16;

/// Whether `pid` runs below `root`. An error when that could not be told, never a no.
pub(super) fn has_ancestor(pid: u32, root: u32) -> Result<bool, String> {
    below(pid, root, |pid| {
        Ok(task_of(pid)?.map(|task| (task.parent, task.started)))
    })
}

/// As [`has_ancestor`], where `read` gives the parent and the start of a process that is there. An
/// ancestor that ends during a walk has left its children to another one, so the walk begins again.
fn below(
    pid: u32,
    root: u32,
    mut read: impl FnMut(u32) -> Result<Option<(u32, u64)>, String>,
) -> Result<bool, String> {
    for _ in 0..WALKS {
        if let Some(answer) = walk(pid, root, &mut read)? {
            return Ok(answer);
        }
    }
    Err(format!("the parents of process {pid} kept ending"))
}

/// One walk up from `pid`. `None` when an ancestor ended meanwhile: its ID names no process, or one
/// that started after its child, or the walk came to one ID twice. The kernel names parent 0 for a
/// process that it is taking off the table. The top of the tree, a child of process 1, counts only
/// when a second read finds the same process.
fn walk(
    pid: u32,
    root: u32,
    read: &mut impl FnMut(u32) -> Result<Option<(u32, u64)>, String>,
) -> Result<Option<bool>, String> {
    let (mut at, mut birth) = (pid, u64::MAX);
    let mut seen = BTreeSet::new();
    while seen.insert(at) {
        let Some((parent, started)) = read(at)? else {
            return Ok((at == pid).then_some(false));
        };
        if started > birth {
            return Ok(None);
        }
        if parent == root {
            return Ok(Some(true));
        }
        if parent < 2 {
            let top = at == pid || parent == 1 && read(at)? == Some((parent, started));
            return Ok(top.then_some(false));
        }
        (at, birth) = (parent, started);
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: u32 = 10;

    /// The answer about process 30 when each read finds the next of `reads`, and how many it took.
    fn asked(reads: &[(u32, Option<(u32, u64)>)]) -> (Result<bool, String>, usize) {
        let mut taken = 0;
        let answer = below(30, ROOT, |pid| {
            let (expected, found) = reads[taken];
            assert_eq!(pid, expected, "read {taken}");
            taken += 1;
            Ok(found)
        });
        (answer, taken)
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
}
