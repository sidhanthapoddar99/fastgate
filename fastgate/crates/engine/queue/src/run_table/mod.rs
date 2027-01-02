//! The table of one run: which of its work holds a thread and which memory, and its one build turn.
//!
//! A build is given the run's whole width, and the run's builds go one at a time. When the run gets
//! wider while a build runs, so does the build, through its [`Feed`]. The kernel shares the cores: a
//! build has a lower priority than the test cases beside it. What cannot be shared is memory, so
//! everything that runs beside a build is charged in the same table: a build for each of its compiler
//! jobs, a case for itself, and a suite of another runner what its language charges for its processes.
//!
//! A table shared across processes is one file. It changes only under a lock of its own, in one step: read, decide, write
//! a new file and rename it over the old one. A reader so sees the old table or the new one, and a
//! process that dies halfway leaves the old one. All rules are in [`fastgate_schedule::run_table`],
//! and where the file lies is in `store`.

mod change;
mod feed;
mod grant;
mod line;
mod rule;
mod store;

pub use feed::{Feed, Pipe, PipeOwner};
pub use grant::Grant;
pub use line::{Line, Sizes};
/// The part of the rule that needs no table: this thread, which is about to wait for `what`, holds
/// no grant.
pub use rule::waits as holds_none;
pub use store::Place;

use change::{read, write};
use fastgate_base::sync::lock;
use fastgate_base::time::{boot_ms, millis};
use fastgate_schedule::run_table::{Allowance, Answer, Ask, Busy, Lack, Long, Next, Table};
use grant::Held;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use store::{MOST_BYTES, Store};

/// The first refusal's reason, written once and never replaced, so it is read without the lock.
const REFUSED: &str = "refused";

/// What a suite of another runner, or the run's shared steps, takes for as long as it runs.
#[derive(Debug, Clone, Copy)]
pub struct Suite {
    /// Its place in the run's order.
    pub place: u32,
    pub slots: u32,
    /// Its processes, which take at most `each` bytes. Of no known size, it is charged none, and
    /// the run's hard limit alone holds it.
    pub processes: u32,
    pub each: u64,
    /// It may start before an earlier suite that waits, because it ends before that one could
    /// start.
    pub passes: bool,
}

/// The run's table.
#[derive(Debug, Clone)]
pub struct Turns {
    store: Arc<Store>,
    feed: &'static dyn Feed,
}

/// The tables in which this process kept a grant, with why. The table says it too, unless it could
/// not be written, so this process stops even then.
static KEPT: Mutex<BTreeMap<PathBuf, String>> = Mutex::new(BTreeMap::new());

impl Turns {
    /// A private command exposes only jobserver pipes to its children. All
    /// changes, including token returns, happen in the coordinator process.
    pub fn local(
        folder: fastgate_base::fs::claimed::Claimed,
        table: Table,
        feed: &'static dyn Feed,
    ) -> Self {
        Self {
            store: Arc::new(Store::local(folder, table)),
            feed,
        }
    }

    /// The table of the run at `place`, whose work shares `allowance` and `slots` test slots, one for
    /// each of its threads. The first to open it makes it, which is the coordinator before it starts a
    /// worker, or a run's only process. Whoever comes later and finds no table gets an error. Every
    /// process of the run names the same `feed`.
    pub fn open(
        place: Place<'_>,
        (allowance, slots): (Allowance, u32),
        feed: &'static dyn Feed,
    ) -> Result<Self, String> {
        let (store, new) = Store::open(place)?;
        let turns = Self {
            store: Arc::new(store),
            feed,
        };
        if new {
            // Under the lock, as every change: a look waits for the table instead of finding none.
            write(&mut turns.store.lock()?, &Table::new(allowance, slots))?;
        }
        Ok(turns)
    }

    /// Every wait for something that another part of the run may hold asks here first, and again
    /// on each look. An error ends the wait: this process kept a grant, so what it waits for may
    /// never come. A fault of another process ends it through the table's refusal.
    #[track_caller]
    pub fn waits(&self, what: &str) -> Result<(), String> {
        rule::waits(what);
        match lock(&KEPT).get(self.store.folder.path()) {
            Some(why) => Err(why.clone()),
            None => Ok(()),
        }
    }

    /// Why this process left memory of this table charged, once it did. A fault of another
    /// process reaches it through the table's refusal instead.
    pub fn kept(&self) -> Option<String> {
        lock(&KEPT).get(self.store.folder.path()).cloned()
    }

    /// Stops the run because the memory of `member` stays charged, as `why` says: this process at
    /// once, and every other through the table, which refuses from then on. The text it gives says
    /// whose memory it is and why, so a user can tell a process that lives on from a fault.
    fn fault(&self, member: &str, why: &str) -> String {
        let text = format!("the memory of `{member}` stays charged: {why}");
        lock(&KEPT)
            .entry(self.store.folder.path().to_owned())
            .or_insert_with(|| text.clone());
        // When this write fails too, this process still stops, and the coordinator settles the
        // worker's rows when it ends.
        let _ = self.ask(member, Ask::Lost { why: &text });
        text
    }

    /// The run starts `member`, a target that may build, as number `place`. It is said before the
    /// target's worker starts, so a later target's build sees it.
    pub fn starts(&self, member: &str, place: u32) -> Result<(), String> {
        self.ask(member, Ask::Starts { place }).map(drop)
    }

    /// Whether `member` must not run its tests yet. It is said before its worker starts, and taken
    /// back by the coordinator, which knows when the targets before it ended.
    pub fn holds(&self, member: &str, holds: bool) -> Result<(), String> {
        self.ask(member, Ask::Holds(holds)).map(drop)
    }

    /// `member` waits for another target's build that it shares, so no build gives way to it. A
    /// table that cannot be written says so at the member's next ask.
    pub fn quiet(&self, member: &str) {
        let _ = self.ask(member, Ask::Quiet);
    }

    /// From this point on the member launches only on slots of its own.
    pub fn own_slots(&self, member: &str) -> Result<(), String> {
        self.ask(member, Ask::OwnSlots).map(drop)
    }

    pub fn retried(&self, member: &str) -> Result<(), String> {
        self.ask(member, Ask::Retried).map(drop)
    }

    /// A build of the target `member`, which the run started as number `place`, that plans with
    /// `sizes`.
    pub fn line<'t>(&'t self, (member, place): (&'t str, u32), sizes: Sizes) -> Line<'t> {
        Line::new(self, (member, place), sizes)
    }

    /// The slot and the memory of one launch of `member`, the target at `place` in the run's order,
    /// that takes at most `each` bytes, or `None` while it is not free or a target with a greater
    /// `next` waits for it. A launch of a compiler job, of `job` bytes, gets the slot instead when it
    /// fits. A target that no longer waits says so with [`Turns::no_launch`].
    pub fn launch(
        &self,
        (member, place): (&str, u32),
        next: Next,
        (each, job): (u64, Option<u64>),
    ) -> Result<Option<Grant>, String> {
        self.launch_ready((member, place), next, (each, job), 1)
    }

    /// One launch and how many cases this member could start, including it.
    /// A wait still holds a single place in line.
    pub fn launch_ready(
        &self,
        (member, place): (&str, u32),
        next: Next,
        (each, job): (u64, Option<u64>),
        ready: u32,
    ) -> Result<Option<Grant>, String> {
        let ask = Ask::Case {
            place,
            ready,
            next,
            each,
            job,
        };
        Ok(match self.ask(member, ask)? {
            Answer::Granted(room) => Some(self.grant(member, Held::Launch(room))),
            Answer::Wait(_) => None,
        })
    }

    /// Whether a regular Cargo call needs the turn borrowed by a one-slot launch.
    pub fn build_waiting(&self) -> Result<bool, String> {
        Ok(read(&self.store.lock()?)?.build_waiting())
    }

    /// The target `member` at `place` has no launch that waits, so it holds back no other.
    pub fn no_launch(&self, (member, place): (&str, u32)) -> Result<(), String> {
        self.ask(member, Ask::NoCase { place }).map(drop)
    }

    /// Takes the slots and the memory of a suite, and gives how many slots it got: fewer than it
    /// asked for only when the run has fewer. They are held until the coordinator settles `member`.
    /// While they are not free the inner error says what lacks, and the suite stands in line under
    /// its name until it asks again or leaves with [`Turns::no_suite`].
    pub fn suite(&self, member: &str, suite: Suite) -> Result<Result<u32, Lack>, String> {
        let work = Long::Suite {
            slots: suite.slots,
            processes: suite.processes,
            each: suite.each,
        };
        let ask = Ask::Long {
            place: suite.place,
            work,
            passes: suite.passes,
        };
        Ok(match self.ask(member, ask)? {
            Answer::Granted(room) => Ok(room.slots),
            Answer::Wait(lack) => Err(lack),
        })
    }

    /// The suite `member`, which starts its processes one by one, goes on with `wanted` of them, each of
    /// at most `each` bytes. Gives how many slots it has now: what it needs no more goes back, and it
    /// gets more while nothing else of the run waits.
    pub fn processes(&self, member: &str, (wanted, each): (u32, u64)) -> Result<u32, String> {
        let slots = wanted;
        match self.ask(member, Ask::Processes { slots, each })? {
            Answer::Granted(room) => Ok(room.slots),
            Answer::Wait(_) => Err("the run's table did not say what the suite holds".into()),
        }
    }

    /// The slots that each suite holds by now, and whether one has work for more of them.
    pub fn suites(&self) -> Result<(BTreeMap<String, u32>, bool), String> {
        let table = read(&self.store.lock()?)?;
        let held = table.suites();
        let held = held.map(|(member, slots)| (member.to_owned(), slots));
        Ok((held.collect(), table.wishes()))
    }

    /// Only growth decisions need this snapshot. It never gives a slot back.
    pub fn quiet_width(&self) -> Result<Option<u32>, String> {
        Ok(read(&self.store.lock()?)?.quiet_width())
    }

    /// The suite `member` waits no more, so it keeps no room.
    pub fn no_suite(&self, member: &str) -> Result<(), String> {
        self.ask(member, Ask::LongEnded).map(drop)
    }

    /// The threads that the run's work uses now. With `slots`, the run has that many from now on:
    /// no test process starts above it, and the build that runs gets no wider and gives back each job
    /// that no compiler uses. What runs goes on, so more can be in use for a while.
    pub fn width(&self, slots: Option<u32>) -> Result<u32, String> {
        let changed = self.change(|table| table.next("", Ask::Width { slots }))?;
        Ok(changed.in_use)
    }

    /// Publish the width and allowance together. If memory comes first, a build in a
    /// narrowing run may have to wait until the next ask to use the extra memory.
    pub fn fund(&self, width: u32, allowance: Allowance) -> Result<u32, String> {
        let slots = Some(width);
        let changed = self.change(|table| {
            let (next, answer) = table.next("", Ask::Width { slots })?;
            Ok((next.raised(allowance), answer))
        })?;
        Ok(changed.in_use)
    }

    /// Tells the run how many cores were `busy` just now and returns the memory it could borrow.
    /// With `extra`, an idle core can also let one more case start for that long. Without a
    /// measurement or without `extra`, an earlier permission to start another case expires.
    pub fn look(&self, busy: Option<Busy>, extra: Option<Duration>) -> Result<u64, String> {
        let until = extra.map(|lasts| boot_ms().saturating_add(millis(lasts)));
        self.loan(Ask::Look { busy, until })
    }

    /// A look at the runner and its cores under one table lock. The
    /// reading lasts two intervals so ordinary scheduling jitter is harmless.
    pub fn measured_look(
        &self,
        busy: Option<Busy>,
        read: impl FnOnce(&Table) -> Option<u64>,
        proven: Option<(u32, u64)>,
        interval: Duration,
    ) -> Result<(u64, bool, Option<u32>), String> {
        let now = boot_ms();
        let until = Some(now.saturating_add(millis(interval)));
        let mut wake = false;
        let mut cases = None;
        let changed = self.change(|table| {
            let (mut table, answer) = table.next("", Ask::Look { busy, until })?;
            if let Some(used) = read(&table) {
                cases = table.measured_cases();
                wake = table
                    .observe(used, now.saturating_add(millis(2 * interval)), proven)
                    .is_some();
            } else {
                table.forget_sample();
            }
            Ok((table, answer))
        })?;
        match changed.answer {
            Answer::Granted(room) => Ok((room.bytes, wake, cases)),
            Answer::Wait(_) => Err("the run's table did not say what loan the run uses".into()),
        }
    }

    /// How many threads a fresh reading can fund, and how many are busy
    /// while other work waits. Both answers must come from the same rows.
    pub(crate) fn demand(
        &self,
        samples: bool,
        ready: bool,
    ) -> (Option<fastgate_schedule::run_table::Demand>, Option<u32>) {
        let snapshot = || read(&self.store.lock().ok()?).ok();
        let Some(mut table) = snapshot() else {
            return (None, None);
        };
        let sampled = if samples {
            table.expire(boot_ms());
            table.demand()
        } else {
            None
        };
        (sampled, table.short_of_threads(ready))
    }

    /// The run may borrow `bytes` beside its own memory from now on. Gives how much of a loan its cases
    /// use, which can be more until enough of them ended.
    pub fn lend(&self, bytes: u64) -> Result<u64, String> {
        self.loan(Ask::Lent { bytes })
    }

    fn loan(&self, ask: Ask<'_>) -> Result<u64, String> {
        match self.ask("", ask)? {
            Answer::Granted(room) => Ok(room.bytes),
            Answer::Wait(_) => Err("the run's table did not say what loan the run uses".into()),
        }
    }

    /// Why nothing of the run may start any more, when a part of it stopped the run.
    ///
    /// It takes no lock, so a look never waits for a writer. It reads the refusal's own file, which
    /// is written once, before the table that refuses, and never replaced, so no writer renames it
    /// under the read; a refusal written after the read is seen by the next look.
    pub fn refusal(&self) -> Result<Option<String>, String> {
        let bytes = self.store.folder.read_bounded(REFUSED, MOST_BYTES)?;
        Ok(bytes.map(|bytes| String::from_utf8_lossy(&bytes).into_owned()))
    }

    /// The coordinator's word on the worker of `member`, which ended: all its processes are gone,
    /// or `lost` says why that could not be shown, and then nothing of the run starts any more.
    pub fn settle(&self, member: &str, lost: Option<&str>) -> Result<(), String> {
        let ask = lost.map_or(Ask::Gone, |why| Ask::Lost { why });
        self.ask(member, ask).map(drop)
    }

    fn grant(&self, member: &str, held: Held) -> Grant {
        Grant {
            turns: self.clone(),
            member: member.to_owned(),
            held,
            tokens: None,
            holds: rule::Holding::here(),
        }
    }

    fn ask(&self, member: &str, ask: Ask<'_>) -> Result<Answer, String> {
        let changed = self.change(|table| table.next(member, ask))?;
        Ok(changed.answer)
    }
}

#[cfg(test)]
pub(crate) mod tests;
