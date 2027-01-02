//! What a build or a launch holds of the run's table, until its processes are shown gone.

use super::{Pipe, Turns, rule};
use fastgate_schedule::run_table::{Answer, Ask, Room};
use std::path::Path;

/// What one build, or one launch beside it, holds. It goes back only by [`Grant::end`], once every
/// process it was for is gone or none started. [`Grant::keep`] leaves it charged, and so does a
/// grant dropped without either, which also stops the run: a debug build then panics, because
/// some path gave no proof.
#[derive(Debug)]
pub struct Grant {
    pub turns: Turns,
    pub(super) member: String,
    pub(super) held: Held,
    /// The tokens of a build whose jobs can change.
    pub(super) tokens: Option<Pipe>,
    pub(super) holds: rule::Holding,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum Held {
    Build(Room),
    Launch(Room),
    /// Given back, or kept for good.
    Settled,
}

impl Grant {
    /// The compiler jobs of a build.
    pub fn jobs(&self) -> Option<u32> {
        match self.held {
            Held::Build(room) => Some(room.jobs),
            Held::Launch(_) | Held::Settled => None,
        }
    }

    /// The named pipe with a token for each job of a build beyond its first, when its jobs can change.
    pub fn tokens(&self) -> Option<&Path> {
        self.tokens.as_ref().map(|pipe| pipe.path.as_path())
    }

    /// The build, which has not started, keeps the jobs that it has by now: nothing would tell its
    /// compilers of others.
    pub fn keeps_its_jobs(&mut self) -> Result<(), String> {
        if let Answer::Granted(room) = self.turns.ask(&self.member, Ask::Keeps)? {
            (self.held, self.tokens) = (Held::Build(room), None);
        }
        Ok(())
    }

    /// Gives it back: every process of it is gone, or none started. A return that cannot be
    /// written stops the run, because the memory then stays charged with no one left to free it.
    pub fn end(self) -> Result<(), String> {
        self.end_build().map(drop)
    }

    /// [`Self::end`], with the most compiler jobs that a build had.
    pub fn end_build(self) -> Result<u32, String> {
        self.release(false).map(|room| room.jobs)
    }

    /// Gives back a failed case's slot and reports whether it ran beside extra launches.
    pub fn failed_case(self) -> Result<bool, String> {
        self.release(true).map(|room| room.overlapped)
    }

    fn release(mut self, failed: bool) -> Result<Room, String> {
        let ask = match std::mem::replace(&mut self.held, Held::Settled) {
            Held::Build(_) => Ask::LongEnded,
            Held::Launch(room) if failed => Ask::CaseFailed { room },
            Held::Launch(room) => Ask::CaseEnded { room },
            Held::Settled => return Ok(Room::default()),
        };
        // End the token reader before another build can take this turn.
        if let Some(mut pipe) = self.tokens.take()
            && let Err(why) = pipe.owner.finish()
        {
            return Err(self
                .turns
                .fault(&self.member, &format!("jobserver failed: {why}")));
        }
        let why = match self.turns.ask(&self.member, ask) {
            Ok(Answer::Granted(room)) => return Ok(room),
            Ok(Answer::Wait(_)) => "the table refused a return".to_owned(),
            Err(why) => format!("its memory could not be given back: {why}"),
        };
        Err(self.turns.fault(&self.member, &why))
    }

    /// Whether it is a launch that got the memory of a compiler job.
    pub fn is_job(&self) -> bool {
        matches!(self.held, Held::Launch(room) if room.jobs > 0)
    }

    /// Whether it is a launch on a core that other work holds and leaves idle.
    pub fn is_guest(&self) -> bool {
        matches!(self.held, Held::Launch(room) if room.guest)
    }

    pub fn is_extra(&self) -> bool {
        matches!(self.held, Held::Launch(room) if room.extra)
    }

    /// How many launches of its member held a slot when it got its own, with itself. The table
    /// counts them in the step that gives the slot. 0 for a build.
    pub fn at_once(&self) -> u32 {
        match self.held {
            Held::Launch(room) => room.at_once,
            Held::Build(_) | Held::Settled => 0,
        }
    }

    /// Hands it to the thread that will use it, which takes it with [`Self::taken`].
    pub fn pass(&mut self) {
        self.holds.pass();
    }

    /// This thread uses it from now on.
    pub fn taken(&mut self) {
        self.holds = rule::Holding::here();
    }

    /// Leaves it charged for good, because `why` says its processes were not shown gone. Nothing of
    /// the run starts any more, and every wait of it ends. The text names the member and `why`.
    pub fn keep(mut self, why: &str) -> String {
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
