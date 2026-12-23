//! What a process has above it, looked at one parent at a time while each of them may be ending.

use rustix::process::{Pid, test_kill_process};
use std::io;
use std::path::Path;

/// What a look at one process on the way found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Seen<T> {
    Here(T),
    /// It has ended, so its children have another parent now.
    Gone,
    /// It runs, but `/proc` does not show it, as for another user's process under `hidepid`.
    Hidden,
}

/// Looks at `pid` through its stat file, which `read` reads and `parse` takes apart.
pub fn look<T>(
    pid: u32,
    read: impl FnOnce(&Path) -> io::Result<Vec<u8>>,
    parse: impl FnOnce(&[u8]) -> Option<T>,
) -> Result<Seen<T>, String> {
    let path = super::stat_path(pid);
    match read(&path) {
        Ok(stat) => parse(&stat)
            .map(Seen::Here)
            .ok_or_else(|| format!("{} has malformed process fields", path.display())),
        Err(e) if super::vanished(&e) || e.kind() == io::ErrorKind::PermissionDenied => {
            let runs = |pid| test_kill_process(pid) != Err(rustix::io::Errno::SRCH);
            let hidden = Pid::from_raw(pid as i32).is_some_and(runs);
            Ok(if hidden { Seen::Hidden } else { Seen::Gone })
        }
        Err(e) => Err(format!("{} could not be read: {e}", path.display())),
    }
}

/// How many walks one question may take before it has no answer.
const WALKS: usize = 16;

/// What a climb came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Climbed {
    /// What `found` said, or no when the climb passed the top of the tree without an answer.
    Answer(bool),
    /// This process, above the first one, is hidden, so nothing says who runs above it.
    Hidden(u32),
}

impl Climbed {
    /// The answer of a caller to whom "nothing says so" is a no.
    pub fn known(self) -> bool {
        self == Self::Answer(true)
    }
}

/// How one walk up from a process ended.
#[derive(PartialEq)]
enum End {
    Answer(Climbed),
    /// A process ended while the one above it was looked at, or that one ended.
    Broken,
    /// A process, by its ID and its start, that names parent 0.
    NoParent(u32, u64),
}

/// Climbs from `pid` through its parents, as `look` shows each, until `found` answers for one of
/// them. `link` gives the parent and the start of a process. A process that ends during a walk has
/// left its children to another one, so the walk begins again. An error when that goes on, never a
/// no.
pub fn climb<T>(
    pid: u32,
    mut look: impl FnMut(u32) -> Result<Seen<T>, String>,
    link: impl Fn(&T) -> (u32, u64),
    found: impl Fn(u32, &T) -> Option<bool>,
) -> Result<Climbed, String> {
    let mut ends = Vec::new();
    for _ in 0..WALKS {
        match walk(pid, &mut look, &link, &found)? {
            End::Answer(answer) => return Ok(answer),
            end => ends.push(end),
        }
    }
    // The kernel names parent 0 for a moment while it takes a process off the table, and always for
    // one whose parent is outside this container. Only the second is there at every walk.
    ends.dedup();
    match ends[..] {
        [End::NoParent(..)] => Ok(Climbed::Answer(false)),
        _ => Err(format!("the parents of process {pid} kept ending")),
    }
}

/// One walk up from `pid`. The kernel gives a child another parent as soon as its own ends, so what
/// a look and `found` say about a parent counts only when a second look at the child finds the same
/// process with the same parent. `pid` has no child on the way and is looked at twice itself.
fn walk<T>(
    pid: u32,
    look: &mut impl FnMut(u32) -> Result<Seen<T>, String>,
    link: &impl Fn(&T) -> (u32, u64),
    found: &impl Fn(u32, &T) -> Option<bool>,
) -> Result<End, String> {
    let (mut at, mut child) = (pid, None);
    loop {
        let (named, answer) = match look(at)? {
            Seen::Here(process) => {
                let answer = found(at, &process).map(Climbed::Answer);
                (link(&process), answer)
            }
            _ if at == pid => return Ok(End::Answer(Climbed::Answer(false))),
            Seen::Hidden => ((0, 0), Some(Climbed::Hidden(at))),
            Seen::Gone => return Ok(End::Broken),
        };
        let (below, before) = child.unwrap_or((at, named));
        if !matches!(look(below)?, Seen::Here(again) if link(&again) == before) {
            return Ok(End::Broken);
        }
        let (parent, started) = named;
        match answer {
            Some(answer) => return Ok(End::Answer(answer)),
            None if at == 1 => return Ok(End::Answer(Climbed::Answer(false))),
            None if parent == 0 => return Ok(End::NoParent(at, started)),
            None => (child, at) = (Some((at, named)), parent),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: u32 = 10;

    /// A process's ID, and its parent and start.
    type Look = (u32, Seen<(u32, u64)>);

    const CHILD: Look = here(30, 20, 5);
    const ADOPTED: Look = here(30, ROOT, 5);
    const FIRST: Look = here(1, 0, 0);

    const fn here(pid: u32, parent: u32, started: u64) -> Look {
        (pid, Seen::Here((parent, started)))
    }

    /// The looks of a walk up `chain` in which nothing ends: each process, then its child again.
    fn whole(chain: &[Look]) -> Vec<Look> {
        let looks = |at: usize| [chain[at], chain[at.saturating_sub(1)]];
        (0..chain.len()).flat_map(looks).collect()
    }

    /// Whether process 30 runs below the root, when each look finds the next of `looks`. Every one
    /// of them must be taken.
    fn asked(looks: &[Look]) -> Result<bool, String> {
        climbed(looks).map(Climbed::known)
    }

    fn climbed(looks: &[Look]) -> Result<Climbed, String> {
        let mut left = looks.iter();
        let look = |pid| {
            let &(expected, found) = left.next().expect("a look too many");
            assert_eq!(pid, expected, "{} looks left", left.len());
            Ok(found)
        };
        let under = |_, &(parent, _): &(u32, u64)| (parent == ROOT).then_some(true);
        let answer = climb(30, look, |&link| link, under);
        assert_eq!(left.len(), 0, "looks left");
        answer
    }

    #[test]
    fn a_parent_that_ends_during_the_walk_leaves_its_child_below_the_root() {
        // It ended, or another process took its ID, or the kernel was taking it off the table.
        let reused = [here(20, 99, 8), ADOPTED];
        let leaving = [here(20, 0, 2), ADOPTED];
        for parent in [&[(20, Seen::Gone)][..], &reused, &leaving] {
            let looks = [&whole(&[CHILD]), parent, &whole(&[ADOPTED])].concat();
            assert_eq!(asked(&looks), Ok(true), "{parent:?}");
        }
    }

    #[test]
    fn a_process_that_took_a_parents_id_in_the_same_tick_is_no_parent() {
        // It runs beside the root, and the child was handed to the root.
        let beside = [here(20, 1, 5), ADOPTED];
        let looks = [&whole(&[CHILD]), &beside[..], &whole(&[ADOPTED])].concat();
        assert_eq!(asked(&looks), Ok(true));
        // It runs below the root, and the child was handed to process 1.
        let orphan = here(30, 1, 5);
        let below = [here(20, ROOT, 5), orphan];
        let looks = [&whole(&[CHILD]), &below[..], &whole(&[orphan, FIRST])].concat();
        assert_eq!(asked(&looks), Ok(false));
    }

    #[test]
    fn a_process_that_ended_or_runs_elsewhere_is_not_below_the_root() {
        let gone = (30, Seen::Gone);
        assert_eq!(asked(&[gone]), Ok(false));
        assert_eq!(asked(&whole(&[CHILD, here(20, 1, 2), FIRST])), Ok(false));
        let ended = [&whole(&[CHILD]), &[(20, Seen::Gone), gone][..]].concat();
        assert_eq!(asked(&ended), Ok(false));
        // It ended after the first look, so the yes was about nobody.
        assert_eq!(asked(&[ADOPTED, gone, gone]), Ok(false));
    }

    #[test]
    fn parents_that_keep_ending_give_no_answer() {
        let walk = [&whole(&[CHILD]), &[(20, Seen::Gone)][..]].concat();
        let answer = asked(&walk.repeat(WALKS));
        assert!(answer.is_err_and(|why| why.contains("kept ending")));
    }

    #[test]
    fn a_hidden_process_ends_the_climb_at_once() {
        let hidden = |pid| (pid, Seen::Hidden);
        assert_eq!(climbed(&[hidden(30)]), Ok(Climbed::Answer(false)));
        assert_eq!(
            climbed(&whole(&[CHILD, hidden(20)])),
            Ok(Climbed::Hidden(20))
        );
        let further = [CHILD, here(20, 15, 4), hidden(15)];
        assert_eq!(climbed(&whole(&further)), Ok(Climbed::Hidden(15)));
        assert!(!Climbed::Hidden(15).known());
        // Gone in one walk and hidden in the next, then hidden in one and gone in the next.
        let gone = [&whole(&[CHILD]), &[(20, Seen::Gone)][..]].concat();
        let looks = [&gone[..], &whole(&[CHILD, hidden(20)])].concat();
        assert_eq!(climbed(&looks), Ok(Climbed::Hidden(20)));
        let ended = [&whole(&[CHILD]), &[hidden(20), ADOPTED][..]].concat();
        let looks = [&ended[..], &gone, &whole(&[ADOPTED])].concat();
        assert_eq!(asked(&looks), Ok(true));
    }

    #[test]
    fn a_process_that_runs_unseen_is_hidden_and_one_that_ended_is_gone() {
        use io::ErrorKind::{NotFound, PermissionDenied, TimedOut};
        let me = std::process::id();
        let look = |pid, why: io::ErrorKind| look(pid, |_| Err(why.into()), |_| Some(()));
        assert_eq!(look(me, NotFound), Ok(Seen::Hidden));
        assert_eq!(look(me, PermissionDenied), Ok(Seen::Hidden));
        assert!(look(me, TimedOut).is_err());
        let mut ended = std::process::Command::new("true").spawn().expect("true");
        ended.wait().expect("reaped");
        assert_eq!(look(ended.id(), NotFound), Ok(Seen::Gone));
    }

    #[test]
    fn parent_0_is_the_top_only_when_every_walk_ends_at_the_same_process() {
        // The parent of process 20 is outside the container.
        let outside = whole(&[CHILD, here(20, 0, 2)]);
        assert_eq!(asked(&outside.repeat(WALKS)), Ok(false));
        assert_eq!(asked(&whole(&[here(30, 0, 5)]).repeat(WALKS)), Ok(false));
        // One walk that ends elsewhere, at another start or at no process is no top.
        let others = [
            whole(&[here(30, 21, 5), here(21, 0, 2)]),
            whole(&[CHILD, here(20, 0, 3)]),
            [&whole(&[CHILD]), &[(20, Seen::Gone)][..]].concat(),
        ];
        for other in others {
            for place in [0, 7, WALKS - 1] {
                let mut walks = vec![outside.clone(); WALKS];
                walks[place].clone_from(&other);
                let answer = asked(&walks.concat());
                assert!(
                    answer.is_err_and(|why| why.contains("kept ending")),
                    "{other:?}"
                );
            }
        }
    }
}
