//! A target's launches: each case, listing and doctest call takes one test slot of the run and its
//! memory, both at once, from the run's table, and gives both back once it is shown gone.
//!
//! No target owns a slot. It says how many launches it may have at once and what it would start
//! next, and the table gives a free slot to the target whose next launch comes first.

use crate::builds::notes::SlotNote;
use crate::runner::clock;
use fastgate_base::sync::lock;
use fastgate_queue::run_table::{Grant, Turns};
use fastgate_schedule::run_table::Next;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How often a target that waits for a slot asks again.
pub(super) const TICK: Duration = Duration::from_millis(10);

/// This target's place among the run's targets.
pub(in crate::runner) struct Member {
    /// The run's table, with this target's name and its place in the run's order, or `None` for a
    /// target that runs alone and only counts its own launches.
    run: Option<(Turns, (String, u32))>,
    /// Its presence in the project cache keeps this group on its own slots in later runs.
    pub(in crate::runner) slot_note: Option<SlotNote>,
    /// The most launches of the target at once.
    cap: u32,
    launches: Arc<AtomicU32>,
    /// The listings that wait for a slot.
    listings: AtomicUsize,
    /// The lock also keeps two asks of the target apart.
    line: Mutex<Line>,
    deadline: Instant,
}

/// The target's one place in line, which all its askers share.
#[derive(Debug, Default)]
struct Line {
    /// Whether the table has the target in line.
    stands: bool,
    /// The askers that wait for a slot.
    waiting: usize,
}

/// One part of the target that asks for slots: what lists its programs, or its case workers. It
/// takes back only its own wish, so the target stays in line while another part of it waits.
pub(in crate::runner) struct Asker<'m> {
    member: &'m Member,
    waits: AtomicBool,
}

/// One listing that waits for a slot, until this is dropped.
struct Listing<'m>(&'m AtomicUsize);

impl<'m> Listing<'m> {
    fn waits(listings: &'m AtomicUsize) -> Self {
        listings.fetch_add(1, Ordering::AcqRel);
        Self(listings)
    }
}

impl Drop for Listing<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// The slot and the memory of one launch. They go back only through [`Launch::end`], with what
/// became of it.
#[derive(Debug)]
pub(in crate::runner) struct Launch {
    grant: Option<Grant>,
    job: bool,
    at_once: u32,
    counted: Counted,
}

/// One launch among those of its target, until this is dropped.
#[derive(Debug)]
pub(in crate::runner) struct Counted {
    launches: Arc<AtomicU32>,
}

impl Drop for Counted {
    fn drop(&mut self) {
        self.launches.fetch_sub(1, Ordering::AcqRel);
    }
}

/// What became of the processes of one launch.
#[derive(Debug)]
pub(in crate::runner) enum Ended {
    /// None started.
    NotStarted,
    /// Each one was shown gone.
    Gone,
    /// They were not shown gone, for this reason.
    Unknown(String),
}

impl Ended {
    /// Adds the end of a later process of the same launch: one not shown gone outweighs all.
    pub(in crate::runner) fn add(&mut self, next: Self) {
        match (&*self, next) {
            (Self::Unknown(_), _) | (_, Self::NotStarted) => {}
            (_, next) => *self = next,
        }
    }

    /// The end of a native launch `ran`, as its supervisor showed it. An error of a launch whose
    /// processes are shown gone is the reason of a case that ended.
    pub(in crate::runner) fn of(ran: &fastgate_run::process::NativeRan) -> Self {
        if ran.retired {
            return Self::Gone;
        }
        let why = match &ran.finished {
            Ok(_) => "its supervisor did not show its processes gone".to_owned(),
            Err(why) => format!(
                "its supervisor did not show its processes gone: {}",
                why.cause
            ),
        };
        Self::Unknown(why)
    }
}

impl Launch {
    /// Whether it may be the compiler job it was asked for, not a case.
    pub(in crate::runner) fn is_job(&self) -> bool {
        self.job
    }

    /// Whether it runs on a core that other work holds and leaves idle, so at a low priority.
    pub(in crate::runner) fn is_guest(&self) -> bool {
        self.grant.as_ref().is_some_and(Grant::is_guest)
    }

    /// How many launches of its target held a slot when it got its own, with itself.
    pub(super) fn at_once(&self) -> u32 {
        self.at_once
    }

    pub(super) fn is_extra(&self) -> bool {
        self.grant.as_ref().is_some_and(Grant::is_extra)
    }

    /// Hands it to the thread that will run it, which takes it with [`Launch::taken`].
    pub(in crate::runner) fn pass(&mut self) {
        self.grant.iter_mut().for_each(Grant::pass);
    }

    /// This thread runs it from now on.
    pub(in crate::runner) fn taken(&mut self) {
        self.grant.iter_mut().for_each(Grant::taken);
    }

    /// Gives both back as `ended` allows, or leaves them held and stops the run. An error says why.
    pub(in crate::runner) fn end(self, ended: Ended) -> Result<(), String> {
        self.finish(ended, false).map(drop)
    }

    pub(super) fn finish(self, ended: Ended, failed: bool) -> Result<bool, String> {
        let Some(grant) = self.grant else {
            return Ok(false);
        };
        match ended {
            Ended::Gone if failed => grant.failed_case(),
            Ended::NotStarted | Ended::Gone => grant.end().map(|()| false),
            Ended::Unknown(why) => Err(grant.keep(&why)),
        }
    }

    /// The grant, for a call that settles it, and the launch's count, which the caller keeps until
    /// the call ended.
    pub(in crate::runner) fn into_parts(self) -> (Option<Grant>, Counted) {
        (self.grant, self.counted)
    }
}

impl Member {
    /// A target that may have `cap` launches at once. `run` holds the run's table with the
    /// target's name and its place in the run's order.
    pub(in crate::runner) fn new(
        cap: u32,
        run: Option<(Turns, (String, u32))>,
        deadline: Instant,
    ) -> Self {
        Self {
            run,
            slot_note: None,
            cap: cap.max(1),
            launches: Arc::default(),
            listings: AtomicUsize::new(0),
            line: Mutex::default(),
            deadline,
        }
    }

    pub(super) fn retried(&self) -> Result<(), String> {
        if let Some((turns, (member, _))) = &self.run {
            turns.retried(member)?;
        }
        Ok(())
    }

    pub(in crate::runner) fn own_slots(&self) -> Result<(), String> {
        if let Some((turns, (member, _))) = &self.run {
            turns.own_slots(member)?;
        }
        Ok(())
    }

    pub(in crate::runner) fn asker(&self) -> Asker<'_> {
        Asker {
            member: self,
            waits: AtomicBool::new(false),
        }
    }

    /// Takes the target out of the line, if it stands there.
    fn leave(&self, line: &mut Line) -> Result<(), String> {
        if let Some((turns, (member, place))) = &self.run
            && std::mem::take(&mut line.stands)
        {
            turns.no_launch((member, *place))?;
        }
        Ok(())
    }
}

impl Drop for Asker<'_> {
    fn drop(&mut self) {
        // A table that cannot be written stops the run at its next ask.
        let _ = self.rest();
    }
}

impl Asker<'_> {
    /// A slot with `each` bytes, if both are free for this target now, or with `job` bytes for a
    /// compiler job when those are free too. If not, the target stands in line for them until its
    /// next ask, or until [`Asker::rest`]. At its cap it stands in no line, because it could not
    /// use a slot. While a listing of the target waits, the next slot is the listing's.
    pub(in crate::runner) fn launch(
        &self,
        next: Next,
        each: u64,
        job: Option<u64>,
        ready: u32,
    ) -> Result<Option<Launch>, String> {
        if self.member.listings.load(Ordering::Acquire) > 0 {
            return Ok(None);
        }
        self.ask(next, each, job, ready)
    }

    fn ask(
        &self,
        next: Next,
        each: u64,
        job: Option<u64>,
        ready: u32,
    ) -> Result<Option<Launch>, String> {
        let target = self.member;
        let mut line = lock(&target.line);
        let available = target
            .cap
            .saturating_sub(target.launches.load(Ordering::Acquire));
        if available == 0 {
            self.waits(&mut line, false);
            target.leave(&mut line)?;
            return Ok(None);
        }
        let mut grant = None;
        if let Some((turns, (member, place))) = &target.run {
            turns.waits("a test slot")?;
            grant =
                turns.launch_ready((member, *place), next, (each, job), ready.min(available))?;
            line.stands = grant.is_none();
            self.waits(&mut line, grant.is_none());
            if grant.is_none() {
                return Ok(None);
            }
        }
        let counted = target.launches.fetch_add(1, Ordering::AcqRel) + 1;
        Ok(Some(Launch {
            job: grant.as_ref().map_or(job.is_some(), Grant::is_job),
            // A launch leaves `launches` only after its slot went back, so ask the table.
            at_once: grant.as_ref().map_or(counted, Grant::at_once),
            grant,
            counted: Counted {
                launches: Arc::clone(&target.launches),
            },
        }))
    }

    /// It has nothing to launch now. Once no part of the target waits, it holds back no other target.
    pub(in crate::runner) fn rest(&self) -> Result<(), String> {
        let mut line = lock(&self.member.line);
        self.waits(&mut line, false);
        if line.waiting > 0 {
            return Ok(());
        }
        self.member.leave(&mut line)
    }

    fn waits(&self, line: &mut Line, waits: bool) {
        if self.waits.swap(waits, Ordering::AcqRel) {
            line.waiting -= 1;
        }
        line.waiting += usize::from(waits);
    }

    /// Waits for the slot of a listing, with `each` bytes, as [`Asker::wait`] does. A listing goes
    /// before the target's cases. It is short, and the order of the cases and the doctests wait for
    /// it.
    pub(in crate::runner) fn list(
        &self,
        each: u64,
        stop: &dyn Fn() -> bool,
    ) -> Result<Option<Launch>, String> {
        let _waits = Listing::waits(&self.member.listings);
        self.wait(Next::Listing, each, stop)
    }

    /// Waits for a slot, with `each` bytes. `None` when the target's deadline came first or `stop`
    /// says so. Whatever holds them is the run's other work, or work of this target that runs.
    pub(in crate::runner) fn wait(
        &self,
        next: Next,
        each: u64,
        stop: &dyn Fn() -> bool,
    ) -> Result<Option<Launch>, String> {
        loop {
            if stop() || clock::now() >= self.member.deadline {
                self.rest()?;
                return Ok(None);
            }
            if let Some(launch) = self.ask(next, each, None, 1)? {
                return Ok(Some(launch));
            }
            fastgate_base::trace::record_poll_wakeup();
            clock::wait(TICK);
        }
    }
}

#[cfg(test)]
mod tests;
