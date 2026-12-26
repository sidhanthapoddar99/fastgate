//! Asking the processes of a tree to end: each of them once, a parent before its children, and none
//! that another fastgate below this one asks itself.

use super::members;
use rustix::process::Signal;
use std::collections::BTreeSet;
use std::time::Instant;

/// Whom a stop asked to end, for as long as it waits for them.
#[derive(Debug, Default)]
pub struct Asked {
    all: BTreeSet<u32>,
    /// Those that end what runs below them themselves.
    relays: BTreeSet<u32>,
    /// How many of them had ended before the last search. None when that ran out of time.
    ended: Option<usize>,
}

impl Asked {
    /// Sends `SIGTERM` to each process that `running` lists and that has not got it yet, and returns
    /// those it could not reach, with why.
    ///
    /// A process below one that was asked in an earlier search is left alone: that one is ending, and
    /// may have started it to clean up. So is all that runs below another fastgate, which asks it
    /// itself. Whoever is left gets asked in a later search once nobody that was asked holds it, so a
    /// search is [`due`](Self::due) again when one of them has ended, also when the last one left
    /// nobody: that one can have started another after it. No search and no signal starts after
    /// `deadline`.
    pub fn ask(
        &mut self,
        deadline: Instant,
        running: impl FnMut() -> Vec<u32>,
    ) -> Vec<(u32, String)> {
        // Before the search, so one that ends meanwhile makes the next search due.
        let ended = self.ended_now();
        let relays = &mut self.relays;
        let mut missed = Vec::new();
        ask_all(deadline, &mut self.all, running, |pid, protected| {
            let held = |above| protected.contains(&above) || relays.contains(&above);
            let nobody = protected.is_empty() && relays.is_empty();
            if !nobody && members::held_by(pid, held) == Ok(true) {
                return false;
            }
            // Read before the signal, which can end it.
            let relay = members::passes_a_stop_on(pid);
            let (reached, fault) = members::signal_descendants_best_effort([pid], Signal::TERM);
            if relay && reached.contains(&pid) {
                relays.insert(pid);
            }
            missed.extend(fault.map(|why| (pid, why)));
            true
        });
        self.ended = (Instant::now() < deadline).then_some(ended);
        missed
    }

    /// Whether a process may be there that is still to be asked.
    pub fn due(&self) -> bool {
        self.all.is_empty() || self.ended != Some(self.ended_now())
    }

    /// Whether another fastgate was asked, which needs time of its own after what it waits for.
    pub fn passed_on(&self) -> bool {
        !self.relays.is_empty()
    }

    /// Whether `pid` is another fastgate that was asked.
    pub fn is_relay(&self, pid: u32) -> bool {
        self.relays.contains(&pid)
    }

    /// How many processes got the signal.
    pub fn count(&self) -> usize {
        self.all.len()
    }

    fn ended_now(&self) -> usize {
        let ended = |pid: &&u32| members::runs(**pid) == Ok(false);
        self.all.iter().filter(ended).count()
    }
}

/// Asks each process that `running` lists and that is not `asked` yet, and adds it there. `ask` sees
/// who was asked earlier or left alone in this pass. It returns false to leave a process alone.
/// A child forked just before its parent was asked is in no list yet, so repeat until nobody is asked.
fn ask_all(
    deadline: Instant,
    asked: &mut BTreeSet<u32>,
    mut running: impl FnMut() -> Vec<u32>,
    mut ask: impl FnMut(u32, &BTreeSet<u32>) -> bool,
) {
    while Instant::now() < deadline {
        let before = asked.len();
        let mut protected = asked.clone();
        for pid in running() {
            if protected.contains(&pid) {
                continue;
            }
            if Instant::now() >= deadline {
                return;
            }
            if ask(pid, &protected) {
                asked.insert(pid);
            } else {
                // Its ancestor may exit before we reach its children. Leave them with it for
                // this pass so the next one can still signal the parent first.
                protected.insert(pid);
            }
        }
        if asked.len() == before {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::io::Read as _;
    use std::process::Stdio;
    use std::time::Duration;

    #[test]
    fn nothing_is_asked_or_looked_for_after_the_deadline() {
        let looked = RefCell::new(0);
        let asked = RefCell::new(Vec::new());
        let deadline = Instant::now() + Duration::from_millis(100);
        let mut known = BTreeSet::new();
        ask_all(
            deadline,
            &mut known,
            || {
                *looked.borrow_mut() += 1;
                vec![1, 2, 3]
            },
            |pid, _| {
                asked.borrow_mut().push(pid);
                std::thread::sleep(Duration::from_millis(150));
                true
            },
        );
        assert_eq!((looked.into_inner(), asked.into_inner()), (1, vec![1]));
        assert_eq!(known, BTreeSet::from([1]));
    }

    /// The search found only the shell, and that one can still start a program before it ends.
    #[test]
    fn a_search_is_due_again_once_a_process_that_was_asked_has_ended() {
        let end = Instant::now() + Duration::from_secs(60);
        let script = "trap '' TERM; echo ready; read end";
        let mut command = std::process::Command::new("sh");
        command.args(["-c", script]);
        command.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut shell = fastgate_base::reaper::spawn(&mut command).expect("a shell");
        let mut ready = [0; 6];
        let mut said = shell.stdout.take().expect("its output");
        said.read_exact(&mut ready).expect("it is ready");
        let mut asked = Asked::default();
        assert!(asked.due(), "nobody was asked yet");
        assert_eq!(asked.ask(end, || vec![shell.id()]), Vec::new());
        assert!(!asked.due(), "whom it asked still runs");
        drop(shell.stdin.take());
        while members::runs(shell.id()) != Ok(false) {
            assert!(Instant::now() < end, "the shell never ended");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(asked.due(), "it may have left somebody");
        shell.wait().expect("collected");
    }

    /// Process 1 ends after the search leaves shell 2 to it, but before it checks the shell's
    /// child 3. Ending 3 first would let 2 finish its wait without ever running its trap.
    #[test]
    fn a_shell_skipped_before_its_parent_exits_still_gets_asked_before_its_child() {
        let end = Instant::now() + Duration::from_secs(60);
        let mut known = BTreeSet::from([1]);
        let mut order = Vec::new();
        let mut parent_alive = true;
        let mut search = || {
            ask_all(
                end,
                &mut known,
                || vec![2, 3],
                |pid, protected| {
                    let held = match pid {
                        2 => std::mem::take(&mut parent_alive) && protected.contains(&1),
                        3 => protected.contains(&2),
                        _ => panic!("unexpected process {pid}"),
                    };
                    if !held {
                        order.push(pid);
                    }
                    !held
                },
            );
        };
        search();
        search();
        assert_eq!(order, [2, 3]);
    }

    /// Process 1 ends at the signal and leaves 2, which it forked just before. Process 3 cleans up,
    /// and its helper 4 is left alone for as long as 3 runs.
    #[test]
    fn a_process_is_asked_once_and_one_that_an_asked_process_holds_is_left_to_it() {
        let end = Instant::now() + Duration::from_secs(30);
        let (mut known, mut order) = (BTreeSet::new(), Vec::new());
        let mut search = |lists: &[&[u32]], held: &[u32]| {
            let mut lists = lists.iter();
            ask_all(
                end,
                &mut known,
                || lists.next().expect("a search after nobody new").to_vec(),
                |pid, protected| {
                    let ask = protected.is_empty() || !held.contains(&pid);
                    order.extend(ask.then_some(pid));
                    ask
                },
            )
        };
        search(&[&[1, 3], &[1, 2, 3, 4], &[2, 3, 4]], &[4]);
        search(&[&[2, 3, 4], &[4]], &[]);
        assert_eq!(order, [1, 3, 2, 4]);
    }
}
