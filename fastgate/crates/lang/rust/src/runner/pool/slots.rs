//! A target's launches: each case, listing and doctest call takes one test slot of the run and its
//! memory, both at once, from the run's table, and gives both back once it is shown gone.
//!
//! No target owns a slot. It says how many launches it may have at once, and the table gives a free
//! slot to the first target in the run's order that can use it.

use crate::builds::turn::{Grant, Turns};
use crate::runner::clock;
use fastgate_base::sync::lock;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How often a target that waits for a slot asks again.
pub(super) const TICK: Duration = Duration::from_millis(10);

/// This target's place among the run's targets.
pub(in crate::runner) struct Member {
    /// The run's table, with this target's name and its place in the run's order, or `None` for a
    /// target that runs alone and only counts its own launches.
    run: Option<(Turns, (String, u32))>,
    /// The most launches of the target at once.
    cap: u32,
    launches: Arc<AtomicU32>,
    /// Whether the table has this target in line. The lock also keeps two asks of it apart.
    in_line: Mutex<bool>,
    deadline: Instant,
}

/// The slot and the memory of one launch. They go back only through [`Launch::end`], with what
/// became of it.
#[derive(Debug)]
pub(in crate::runner) struct Launch {
    grant: Option<Grant>,
    counted: Counted,
}

/// One launch among those of its target, until this is dropped.
#[derive(Debug)]
pub(in crate::runner) struct Counted(Arc<AtomicU32>);

impl Drop for Counted {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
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
        let Some(grant) = self.grant else {
            return Ok(());
        };
        match ended {
            Ended::NotStarted | Ended::Gone => grant.end(),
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
            cap: cap.max(1),
            launches: Arc::default(),
            in_line: Mutex::new(false),
            deadline,
        }
    }

    /// The most launches of the target at once.
    pub(in crate::runner) fn cap(&self) -> u32 {
        self.cap
    }

    /// A slot with `each` bytes, if both are free for this target now. If not, the target stands
    /// in line for them until its next ask, or until [`Member::rest`]. At its cap it stands in no
    /// line, because it could not use a slot.
    pub(in crate::runner) fn launch(&self, each: u64) -> Result<Option<Launch>, String> {
        let mut in_line = lock(&self.in_line);
        if self.launches.load(Ordering::Acquire) >= self.cap {
            self.leave(&mut in_line)?;
            return Ok(None);
        }
        let mut grant = None;
        if let Some((turns, (member, place))) = &self.run {
            turns.waits("a test slot")?;
            grant = turns.launch((member, *place), each)?;
            *in_line = grant.is_none();
            if *in_line {
                return Ok(None);
            }
        }
        self.launches.fetch_add(1, Ordering::AcqRel);
        Ok(Some(Launch {
            grant,
            counted: Counted(Arc::clone(&self.launches)),
        }))
    }

    /// The target has nothing to launch now, so it holds back no other target.
    pub(in crate::runner) fn rest(&self) -> Result<(), String> {
        self.leave(&mut lock(&self.in_line))
    }

    fn leave(&self, in_line: &mut bool) -> Result<(), String> {
        if let Some((turns, (member, place))) = &self.run
            && std::mem::take(in_line)
        {
            turns.no_launch((member, *place))?;
        }
        Ok(())
    }

    /// Waits for a slot with `each` bytes. `None` when the target's deadline came first or `stop`
    /// says so. Whatever holds them is the run's other work, or work of this target that runs.
    pub(in crate::runner) fn wait(
        &self,
        each: u64,
        stop: &dyn Fn() -> bool,
    ) -> Result<Option<Launch>, String> {
        loop {
            if let Some(launch) = self.launch(each)? {
                return Ok(Some(launch));
            }
            if stop() || clock::now() >= self.deadline {
                self.rest()?;
                return Ok(None);
            }
            fastgate_base::trace::record_poll_wakeup();
            clock::wait(TICK);
        }
    }
}

#[cfg(test)]
mod tests;
