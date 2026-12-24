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
    /// Whether the last search left a process to one of them.
    left: bool,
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
    /// search is [`due`](Self::due) again when one of them has ended. No search and no signal starts
    /// after `deadline`.
    pub fn ask(
        &mut self,
        deadline: Instant,
        running: impl FnMut() -> Vec<u32>,
    ) -> Vec<(u32, String)> {
        // Before the search, so one that ends meanwhile makes the next search due.
        let ended = self.ended_now();
        let relays = &mut self.relays;
        let mut missed = Vec::new();
        self.left = ask_all(deadline, &mut self.all, running, |pid, before| {
            let asked = |above| before.contains(&above) || relays.contains(&above);
            let nobody = before.is_empty() && relays.is_empty();
            if !nobody && members::held_by(pid, asked) == Ok(true) {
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
        let whole = Instant::now() < deadline;
        self.left |= !whole;
        self.ended = whole.then_some(ended);
        missed
    }

    /// Whether a process may be there that is still to be asked.
    pub fn due(&self) -> bool {
        self.all.is_empty() || self.left && self.ended != Some(self.ended_now())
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
/// who was asked in earlier searches and says no to a process that is left alone; the answer is
/// whether there was one. One forked just before its parent was asked is in no list yet, so the
/// search repeats until it asks nobody.
fn ask_all(
    deadline: Instant,
    asked: &mut BTreeSet<u32>,
    mut running: impl FnMut() -> Vec<u32>,
    mut ask: impl FnMut(u32, &BTreeSet<u32>) -> bool,
) -> bool {
    let mut left = false;
    while Instant::now() < deadline {
        let before = asked.clone();
        left = false;
        for pid in running() {
            if before.contains(&pid) {
                continue;
            }
            if Instant::now() >= deadline {
                return left;
            }
            if ask(pid, &before) {
                asked.insert(pid);
            } else {
                left = true;
            }
        }
        if asked.len() == before.len() {
            break;
        }
    }
    left
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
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
                |pid, before| {
                    let ask = before.is_empty() || !held.contains(&pid);
                    order.extend(ask.then_some(pid));
                    ask
                },
            )
        };
        assert!(search(&[&[1, 3], &[1, 2, 3, 4], &[2, 3, 4]], &[4]));
        assert!(!search(&[&[2, 3, 4], &[4]], &[]));
        assert_eq!(order, [1, 3, 2, 4]);
    }
}
