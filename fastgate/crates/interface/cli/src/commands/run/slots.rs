//! The threads that the worker of a suite holds in the table of its run, for a runner that starts its
//! processes one by one.

use fastgate_base::sync::lock;
use fastgate_lang_rust::builds::turn;
use fastgate_queue::run_table::{Place, Turns};
use fastgate_run::contract::Slots;
use fastgate_schedule::run_table::Allowance;
use std::sync::Mutex;

/// The slots of one worker, which its coordinator took for it before it started.
pub(super) struct Held<'a> {
    /// The run of the worker, which is its name in the table.
    member: &'a str,
    /// Where the table lies, and what it was made with.
    place: Place<'a>,
    made: (Allowance, u32),
    /// The memory that one process takes at most.
    each: u64,
    now: Mutex<Now>,
}

struct Now {
    /// The table, once the runner has asked for another number.
    turns: Option<Turns>,
    slots: u32,
    /// Whether the table knows that the worker has work for more.
    wishes: bool,
}

impl<'a> Held<'a> {
    /// The `slots` of `member`, in the table at `place` of a run whose work shares `allowance`.
    pub(super) fn new(
        (member, slots): (&'a str, u32),
        (place, allowance): (Place<'a>, Allowance),
        each: u64,
    ) -> Self {
        let slots = slots.max(1);
        let now = Now {
            turns: None,
            slots,
            wishes: false,
        };
        Self {
            member,
            place,
            made: (allowance, slots),
            each,
            now: Mutex::new(now),
        }
    }

    fn ask(&self, now: &mut Now, wanted: u32) -> Result<(), String> {
        if now.turns.is_none() {
            let (allowance, slots) = self.made;
            now.turns = Some(turn::open(self.place, allowance, slots)?);
        }
        if let Some(turns) = &now.turns {
            now.slots = turns.processes(self.member, (wanted, self.each))?;
            now.wishes = wanted > now.slots;
        }
        Ok(())
    }
}

impl Slots for Held<'_> {
    fn hold(&self, wanted: u32) -> u32 {
        let wanted = wanted.max(1);
        let mut now = lock(&self.now);
        if wanted != now.slots || now.wishes {
            // Without an answer the worker goes on with the slots that it is known to hold.
            let _ = self.ask(&mut now, wanted);
        }
        now.slots.min(wanted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_base::fs::claimed::Claimed;
    use fastgate_queue::run_table::Suite;
    use std::collections::BTreeMap;

    const GIB: u64 = 1 << 30;

    #[test]
    fn a_worker_gives_back_what_it_needs_no_more_and_gets_what_others_leave() {
        let dir = tempfile::tempdir().expect("a folder");
        let run = Claimed::claim(&dir.path().join("run")).expect("the run's folder");
        let place = Place {
            run: &run,
            memory: None,
        };
        let allowance = Allowance {
            memory: 8 * GIB,
            most: None,
        };
        let table = turn::open(place, allowance, 4).expect("the run's table");
        let suite = |place, slots| Suite {
            place,
            slots,
            processes: slots,
            each: GIB,
            passes: false,
        };
        assert_eq!(table.suite("api", suite(1, 2)), Ok(Ok(2)));
        assert_eq!(table.suite("web", suite(2, 2)), Ok(Ok(2)));
        let api = Held::new(("api", 2), (place, allowance), GIB);
        assert_eq!(api.hold(2), 2);
        assert_eq!(api.hold(3), 2, "the other suite has the rest");
        let held = |api: u32, wishes: bool| {
            let held = [("api", api), ("web", 2)].map(|(name, slots)| (name.to_owned(), slots));
            Ok::<_, String>((BTreeMap::from(held), wishes))
        };
        assert_eq!(table.suites(), held(2, true));
        assert_eq!(api.hold(2), 2);
        assert_eq!(table.suites(), held(2, false));
        assert_eq!(api.hold(1), 1);
        assert_eq!(table.suites(), held(1, false));
        table.settle("web", None).expect("it ended");
        assert_eq!(api.hold(3), 3);
    }

    #[test]
    fn a_worker_without_its_table_keeps_the_slots_it_started_with() {
        let dir = tempfile::tempdir().expect("a folder");
        let run = Claimed::claim(&dir.path().join("run")).expect("the run's folder");
        let place = Place {
            run: &run,
            memory: None,
        };
        let allowance = Allowance {
            memory: GIB,
            most: None,
        };
        let api = Held::new(("api", 2), (place, allowance), GIB);
        assert_eq!((api.hold(1), api.hold(5)), (1, 2));
    }
}
