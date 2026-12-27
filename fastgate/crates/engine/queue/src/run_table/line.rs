//! The builds of a run that wait for its one build turn.

use super::Turns;
use super::change::Changed;
use super::grant::{Grant, Held};
use fastgate_schedule::run_table::{Answer, Ask, Grows, Long};
use std::time::{Duration, Instant};

/// How long a build leaves a free turn to a target that the run started before it and that has not
/// asked yet. Targets that start together ask within hundredths of a second of each other, and the
/// one that comes second waits for a whole build. A target may also stay silent, because it prepares
/// something first or builds nothing, so this ends, and only one build of the run waits for it.
pub(super) const GIVES_WAY: Duration = Duration::from_millis(200);

/// The memory that a build plans with, in bytes.
#[derive(Debug, Clone, Copy)]
pub struct Sizes {
    /// The charge for one job given the bytes left for compilers and the test slots requested.
    pub job: fn(u64, u32) -> u64,
    /// What it leaves free for a case of another target.
    pub beside: u64,
}

/// A build in line for the turn, or that has it and collects its memory. It leaves when dropped.
#[derive(Debug)]
pub struct Line<'t> {
    turns: &'t Turns,
    member: &'t str,
    place: u32,
    sizes: Sizes,
    grows: Grows,
    pub(super) since: Instant,
    granted: bool,
}

impl<'t> Line<'t> {
    pub(super) fn new(turns: &'t Turns, (member, place): (&'t str, u32), sizes: Sizes) -> Self {
        Self {
            turns,
            member,
            place,
            sizes,
            grows: Grows::Perhaps,
            since: Instant::now(),
            granted: false,
        }
    }

    /// When the target is `alone` in its run, the build takes the room of the case beside it as
    /// well: the target's own cases start only once it ended.
    pub fn alone(mut self, alone: bool) -> Self {
        if alone {
            self.sizes.beside = 0;
        }
        self
    }

    /// Whether the build's jobs can change while it runs.
    pub fn growing(mut self, grows: Grows) -> Self {
        self.grows = grows;
        self
    }

    /// The turn and the memory of a build of at most `width` jobs, with `slots` test slots for the
    /// doctests it runs itself, or `None` while it waits.
    pub fn ready(&mut self, width: u32, slots: u32) -> Result<Option<Grant>, String> {
        let beside = self.sizes.beside;
        let Changed { answer, pipe, .. } = self.turns.change(|table| {
            let work = Long::Build {
                width,
                slots,
                each: (self.sizes.job)(table.compiler_memory(beside), slots),
                beside,
                yields: self.since.elapsed() < GIVES_WAY,
                grows: self.grows,
            };
            let ask = Ask::Long {
                place: self.place,
                work,
                passes: false,
            };
            table.next(self.member, ask)
        })?;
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
