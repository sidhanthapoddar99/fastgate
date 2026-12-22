//! What a process has above it, read one parent at a time while each of them may be ending.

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
/// them. `link` gives the parent and the start of what was read. The top of the tree answers no; it
/// is a child of process 1, which is not read itself. An ancestor that ends during a walk has left
/// its children to another one, so the walk begins again. An error when that goes on, never a no.
pub fn climb<T>(
    pid: u32,
    mut read: impl FnMut(u32) -> Result<Option<T>, String>,
    link: impl Fn(&T) -> (u32, u64),
    found: impl Fn(u32, &T) -> Option<bool>,
) -> Result<bool, String> {
    let mut ends = Vec::new();
    for _ in 0..WALKS {
        match walk(pid, &mut read, &link, &found)? {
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
fn walk<T>(
    pid: u32,
    read: &mut impl FnMut(u32) -> Result<Option<T>, String>,
    link: &impl Fn(&T) -> (u32, u64),
    found: &impl Fn(u32, &T) -> Option<bool>,
) -> Result<End, String> {
    let (mut at, mut birth) = (pid, u64::MAX);
    let mut seen = BTreeSet::new();
    while seen.insert(at) {
        let process = match read(at)? {
            Some(process) => process,
            None if at == pid => return Ok(End::Answer(false)),
            None => return Ok(End::Broken),
        };
        let (parent, started) = link(&process);
        if started > birth {
            return Ok(End::Broken);
        }
        if let Some(answer) = found(at, &process) {
            return Ok(End::Answer(answer));
        }
        match parent {
            0 | 1 if at == pid => return Ok(End::Answer(false)),
            0 => return Ok(End::NoParent(at, started)),
            1 => {
                let top = read(at)?.is_some_and(|again| link(&again) == (1, started));
                return Ok(if top { End::Answer(false) } else { End::Broken });
            }
            parent => (at, birth) = (parent, started),
        }
    }
    Ok(End::Broken)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: u32 = 10;

    /// Whether process 30 runs below the root, when each read finds the next of `reads`, a parent
    /// and a start, and how many it took.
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

    fn below(
        pid: u32,
        root: u32,
        read: impl FnMut(u32) -> Result<Option<(u32, u64)>, String>,
    ) -> Result<bool, String> {
        let found = |_, &(parent, _): &(u32, u64)| (parent == root).then_some(true);
        climb(pid, read, |&link| link, found)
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
