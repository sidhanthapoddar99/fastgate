//! The one build turn and the one amount of memory of a run, as a table of the run.
//!
//! A build is given the run's whole width, and the run's builds go one at a time. When the run gets
//! wider while a build runs, so does the build, through its jobserver ([`tokens`]): Cargo reads its
//! job count only once, when it starts. The kernel shares the cores: a build has a lower priority
//! than the test cases beside it. What cannot be shared is memory, so everything that runs beside
//! a build is charged in the same table: a build for each of its compiler jobs, a case for itself,
//! and a suite of another runner what its language charges for its processes.
//!
//! The table is one file. It changes only under a lock of its own, in one step: read, decide, write
//! a new file and rename it over the old one. A reader so sees the old table or the new one, and a
//! process that dies halfway leaves the old one. All rules are in [`table`], and where the file lies is
//! in [`store`].

mod rule;
mod store;
mod table;
mod tokens;

pub use store::Place;
use store::{Locked, MOST_BYTES, Store};

use crate::jobs::{CASE_BYTES, JOB_BYTES};
use fastgate_base::sync::lock;
use fastgate_base::time::{boot_ms, millis};
use fastgate_run::machine::Allowance;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use table::{Answer, Ask, Long, Room, Table};
pub use table::{Busy, Lack};
pub(crate) use table::{Next, Takes};
use tokens::{Pipe, Tokens};

/// The first refusal's reason, written once and never replaced, so it is read without the lock.
const REFUSED: &str = "refused";
/// How long a build leaves a free turn to a target that the run started before it and that has not
/// asked yet. Targets that start together ask within hundredths of a second of each other, and the
/// one that comes second waits for a whole build. A target may also stay silent, because it prepares
/// something first or builds nothing, so this ends, and only one build of the run waits for it.
const GIVES_WAY: Duration = Duration::from_millis(200);

/// What a suite of another runner, or the run's shared steps, takes for as long as it runs.
#[derive(Debug, Clone, Copy)]
pub struct Suite {
    /// Its place in the run's order.
    pub place: u32,
    pub slots: u32,
    /// The fewest of those it can start on. It has a process less for each it does not get.
    pub least: u32,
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
}

/// The tables in which this process kept a grant, with why. The table says it too, unless it could
/// not be written, so this process stops even then.
static KEPT: Mutex<BTreeMap<PathBuf, String>> = Mutex::new(BTreeMap::new());

/// The part of the rule that needs no table: this thread, which is about to wait for `what`, holds
/// no grant.
pub(crate) use rule::waits as holds_none;

/// What one build, or one launch beside it, holds. It goes back only by [`Grant::end`], once every
/// process it was for is gone or none started. [`Grant::keep`] leaves it charged, and so does a
/// grant dropped without either, which also stops the run: a debug build then panics, because
/// some path gave no proof.
#[derive(Debug)]
pub(crate) struct Grant {
    pub(crate) turns: Turns,
    member: String,
    held: Held,
    /// The tokens of a build whose jobs can change.
    tokens: Option<Pipe>,
    holds: rule::Holding,
}

#[derive(Debug, Clone, Copy)]
enum Held {
    Build(Room),
    Launch(Room),
    /// Given back, or kept for good.
    Settled,
}

impl Grant {
    /// The compiler jobs of a build.
    pub(crate) fn jobs(&self) -> Option<u32> {
        match self.held {
            Held::Build(room) => Some(room.jobs),
            Held::Launch(_) | Held::Settled => None,
        }
    }

    /// The named pipe with a token for each job of a build beyond its first, when its jobs can change.
    pub(crate) fn tokens(&self) -> Option<&Path> {
        self.tokens.as_ref().map(|pipe| pipe.path.as_path())
    }

    /// The build, which has not started, keeps the jobs that it has by now: nothing would tell its
    /// compilers of others.
    pub(crate) fn keeps_its_jobs(&mut self) -> Result<(), String> {
        if let Answer::Granted(room) = self.turns.ask(&self.member, Ask::Keeps)? {
            (self.held, self.tokens) = (Held::Build(room), None);
        }
        Ok(())
    }

    /// Gives it back: every process of it is gone, or none started. A return that cannot be
    /// written stops the run, because the memory then stays charged with no one left to free it.
    pub(crate) fn end(self) -> Result<(), String> {
        self.end_build().map(drop)
    }

    /// [`Self::end`], with the most compiler jobs that a build had.
    pub(crate) fn end_build(mut self) -> Result<u32, String> {
        let ask = match std::mem::replace(&mut self.held, Held::Settled) {
            Held::Build(_) => Ask::LongEnded,
            Held::Launch(room) => Ask::CaseEnded { room },
            Held::Settled => return Ok(0),
        };
        let why = match self.turns.ask(&self.member, ask) {
            Ok(Answer::Granted(room)) => return Ok(room.jobs),
            Ok(Answer::Wait(_)) => return Ok(0),
            Err(why) => format!("its memory could not be given back: {why}"),
        };
        Err(self.turns.fault(&self.member, &why))
    }

    /// Whether it is a launch that got the memory of a compiler job.
    pub(crate) fn is_job(&self) -> bool {
        matches!(self.held, Held::Launch(room) if room.jobs > 0)
    }

    /// Whether it is a launch on a core that other work holds and leaves idle.
    pub(crate) fn is_guest(&self) -> bool {
        matches!(self.held, Held::Launch(room) if room.guest)
    }

    /// Hands it to the thread that will use it, which takes it with [`Self::taken`].
    pub(crate) fn pass(&mut self) {
        self.holds.pass();
    }

    /// This thread uses it from now on.
    pub(crate) fn taken(&mut self) {
        self.holds = rule::Holding::here();
    }

    /// Leaves it charged for good, because `why` says its processes were not shown gone. Nothing of
    /// the run starts any more, and every wait of it ends. The text names the member and `why`.
    pub(crate) fn keep(mut self, why: &str) -> String {
        self.held = Held::Settled;
        self.turns.fault(&self.member, why)
    }
}

impl Drop for Grant {
    fn drop(&mut self) {
        if matches!(self.held, Held::Settled) {
            return;
        }
        self.held = Held::Settled;
        let why = "it was dropped without proof that its processes were gone";
        self.turns.fault(&self.member, why);
        debug_assert!(
            std::thread::panicking(),
            "a grant of `{}` was dropped without an end or a keep",
            self.member
        );
    }
}

/// A build in line for the turn, or that has it and collects its memory. It leaves when dropped.
#[derive(Debug)]
pub(crate) struct Line<'t> {
    turns: &'t Turns,
    member: &'t str,
    place: u32,
    /// The memory it leaves free for a case of another target.
    beside: u64,
    /// Whether its jobs can change while it runs.
    grows: bool,
    since: Instant,
    granted: bool,
}

impl Line<'_> {
    /// When the target is `alone` in its run, the build takes the room of the case beside it as
    /// well: the target's own cases start only once it ended.
    pub(crate) fn alone(mut self, alone: bool) -> Self {
        if alone {
            self.beside = 0;
        }
        self
    }

    /// Without `grows`, the build keeps the jobs it starts with.
    pub(crate) fn growing(mut self, grows: bool) -> Self {
        self.grows = grows;
        self
    }

    /// The turn and the memory of a build of at most `width` jobs, with `slots` test slots for the
    /// doctests it runs itself, or `None` while it waits.
    pub(crate) fn ready(&mut self, width: u32, slots: u32) -> Result<Option<Grant>, String> {
        let work = Long::Build {
            width,
            slots,
            each: JOB_BYTES,
            beside: self.beside,
            yields: self.since.elapsed() < GIVES_WAY,
            grows: self.grows,
        };
        let ask = Ask::Long {
            place: self.place,
            work,
            passes: false,
        };
        let Changed { answer, pipe, .. } =
            self.turns.change(|table| table.next(self.member, ask))?;
        let Answer::Granted(room) = answer else {
            return Ok(None);
        };
        self.granted = true;
        let mut grant = self.turns.grant(self.member, Held::Build(room));
        grant.tokens = pipe;
        Ok(Some(grant))
    }
}

impl Drop for Line<'_> {
    fn drop(&mut self) {
        // A place that stays in line would hold back every build behind it.
        if !self.granted
            && let Err(why) = self.turns.ask(self.member, Ask::LongEnded)
        {
            let why = format!("its place in line could not be given back: {why}");
            self.turns.fault(self.member, &why);
        }
    }
}

/// What one change of the table brought.
struct Changed {
    answer: Answer,
    /// The pipe of a build that starts.
    pipe: Option<Pipe>,
    /// The threads in use by then, without those of the jobs that the running build gave back.
    in_use: u32,
}

impl Turns {
    /// The table of the run at `place`, whose work shares `allowance` and `slots` test slots, one for
    /// each of its threads. The first to open it makes it, which is the coordinator before it starts a
    /// worker, or a run's only process. Whoever comes later and finds no table gets an error.
    pub fn open(place: Place<'_>, allowance: Allowance, slots: u32) -> Result<Self, String> {
        let (store, new) = Store::open(place)?;
        let turns = Self {
            store: Arc::new(store),
        };
        if new {
            // Under the lock, as every change: a look waits for the table instead of finding none.
            write(&turns.store.lock()?, &Table::new(allowance, slots))?;
        }
        Ok(turns)
    }

    /// The run got more memory, and its work shares `allowance` from now on. Every wait for memory
    /// looks at the table again, so none has to be told.
    pub fn raise(&self, allowance: Allowance) -> Result<(), String> {
        self.change(|table| Ok((table.raised(allowance), Answer::Granted(Room::default()))))
            .map(drop)
    }

    /// Every wait for something that another part of the run may hold asks here first, and again
    /// on each look. An error ends the wait: this process kept a grant, so what it waits for may
    /// never come. A fault of another process ends it through the table's refusal.
    #[track_caller]
    pub(crate) fn waits(&self, what: &str) -> Result<(), String> {
        rule::waits(what);
        match lock(&KEPT).get(self.store.folder.path()) {
            Some(why) => Err(why.clone()),
            None => Ok(()),
        }
    }

    /// Why this process left memory of this table charged, once it did. A fault of another
    /// process reaches it through the table's refusal instead.
    pub(crate) fn kept(&self) -> Option<String> {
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
    pub(crate) fn quiet(&self, member: &str) {
        let _ = self.ask(member, Ask::Quiet);
    }

    /// A build of `member`, whose target the run started as number `place`.
    pub(crate) fn line<'t>(&'t self, member: &'t str, place: u32) -> Line<'t> {
        Line {
            turns: self,
            member,
            place,
            beside: CASE_BYTES,
            grows: true,
            since: Instant::now(),
            granted: false,
        }
    }

    /// The slot and the memory of one launch of `member`, the target at `place` in the run's order,
    /// that takes at most `each` bytes, or `None` while it is not free or a target with a greater
    /// `next` waits for it. A launch of a compiler job,
    /// of `job` bytes, gets the slot instead when it fits. A target that no longer waits says so
    /// with [`Turns::no_launch`].
    pub(crate) fn launch(
        &self,
        (member, place): (&str, u32),
        next: Next,
        (each, job): (u64, Option<u64>),
    ) -> Result<Option<Grant>, String> {
        let ask = Ask::Case {
            place,
            next,
            each,
            job,
        };
        Ok(match self.ask(member, ask)? {
            Answer::Granted(room) => Some(self.grant(member, Held::Launch(room))),
            Answer::Wait(_) => None,
        })
    }

    /// The target `member` at `place` has no launch that waits, so it holds back no other.
    pub(crate) fn no_launch(&self, (member, place): (&str, u32)) -> Result<(), String> {
        self.ask(member, Ask::NoCase { place }).map(drop)
    }

    /// Takes the slots and the memory of a suite, and gives how many slots it got. They are held
    /// until the coordinator settles `member`. While they are not free the inner error says what
    /// lacks, and the suite stands in line under its name until it asks again or leaves with
    /// [`Turns::no_suite`].
    pub fn suite(&self, member: &str, suite: Suite) -> Result<Result<u32, Lack>, String> {
        let work = Long::Suite {
            slots: suite.slots,
            least: suite.least,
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

    /// Tells the run how many cores were `busy` just now, which counts for the time `lasts`. While one
    /// is idle and its cases hold every slot, one more case than now may start. `None`, when nothing
    /// could be measured, takes back what an earlier look allowed. Gives the loan that the run could
    /// use beside its own memory, for what it holds and for that case.
    pub fn look(&self, busy: Option<Busy>, lasts: Duration) -> Result<u64, String> {
        let until = boot_ms().saturating_add(millis(lasts));
        self.loan(Ask::Look { busy, until })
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

    /// Changes the table by one `step`, and the tokens of the running build with it.
    fn change(
        &self,
        step: impl FnOnce(&Table) -> Result<(Table, Answer), String>,
    ) -> Result<Changed, String> {
        // Every look takes the lock: a file read without it may be the one a writer has just
        // replaced, which then has no name left and cannot be shown to be the run's own.
        let held = self.store.lock()?;
        let mut table = read(&held)?;
        table.expire(boot_ms());
        let (mut next, answer) = step(&table)?;
        if table.refused().is_none()
            && let Some(why) = next.refused()
        {
            self.store.folder.write_once(REFUSED, why.as_bytes())?;
        }
        let tokens = Tokens::of(self.store.folder.path());
        let mut pipe = None;
        match (table.jobs(), next.jobs()) {
            // Without a pipe the build keeps the jobs it starts with.
            (None, Some(jobs)) => match tokens.make(jobs.saturating_sub(1)) {
                Ok(made) => pipe = Some(made),
                Err(_) => next.fixed(),
            },
            (Some(_), None) => tokens.remove(),
            (Some(jobs), Some(_)) if next.over() > 0 => {
                // What cannot be taken stays charged.
                let taken = tokens.take(next.over()).unwrap_or(0);
                next.resize(jobs.saturating_sub(taken));
            }
            _ => {}
        }
        let before = table.jobs().or(next.jobs()).unwrap_or(0);
        let more = next.jobs().map_or(0, |now| now.saturating_sub(before));
        if more > 0 {
            next.tells(more);
        }
        if next != table {
            write(&held, &next)?;
        }
        // Only what the table charges by now may start. The table says so until the build has the
        // tokens, so whoever comes after a process that died here knows that it may not have them.
        if more > 0 {
            match tokens.add(more) {
                Ok(()) => next.told(),
                Err(_) => {
                    next.resize(before);
                    next.tells(0);
                }
            }
            write(&held, &next)?;
        }
        Ok(Changed {
            answer,
            pipe,
            in_use: next.in_use(),
        })
    }
}

fn read(held: &Locked<'_>) -> Result<Table, String> {
    let fault = |why: &str| format!("the run's memory table {why}");
    let bytes = held.read()?.ok_or_else(|| fault("is missing"))?;
    let table: Table =
        serde_json::from_slice(&bytes).map_err(|why| fault(&format!("cannot be read: {why}")))?;
    if !table.known() {
        return Err(fault("is another version's"));
    }
    Ok(table)
}

fn write(held: &Locked<'_>, table: &Table) -> Result<(), String> {
    let bytes = serde_json::to_vec(table).map_err(|why| why.to_string())?;
    held.write(&bytes)
}

#[cfg(test)]
mod tests;
