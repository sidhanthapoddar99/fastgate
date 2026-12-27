//! The compiler jobs of the one build that runs, which gets wider and narrower with its run.

use super::{Jobs, Room, Table};

impl Table {
    /// The room for compilers once running cases end, leaving one case beside the build.
    pub fn compiler_memory(&self, beside: u64) -> u64 {
        self.free(false)
            .bytes
            .saturating_sub(self.allowance.charge(beside))
    }

    /// The jobs of a compile of at most `width`. It gets what the suites leave, so it never starts
    /// narrower because of the cases that run, which end soon.
    pub(super) fn compiles(&self, width: u32, (each, beside): (u64, u64)) -> u32 {
        let suites: u64 = self.suites.values().map(|room| room.bytes).sum();
        let left = self.allowance.memory.saturating_sub(suites);
        self.build_jobs(width, left, (each, beside))
    }

    /// The jobs, of `each` bytes, of a build of at most `width` on `left` bytes: what these hold
    /// beside a case that takes at most `beside`, so one of another target can still start beside it.
    /// At least one job when there is room for it.
    pub(super) fn build_jobs(&self, width: u32, left: u64, (each, beside): (u64, u64)) -> u32 {
        if left < each {
            return 0;
        }
        let left = left.saturating_sub(self.allowance.charge(beside));
        width.min(jobs_on(left, each).max(1))
    }

    /// What the running build holds and asks for, while its jobs can change.
    pub(super) fn growing(&self) -> Option<(Room, Jobs)> {
        let turn = self.turn.as_ref()?;
        Some((turn.room, turn.grows?))
    }

    /// The jobs that the running build has now, while they can change.
    pub fn jobs(&self) -> Option<u32> {
        self.growing().map(|(room, _)| room.jobs)
    }

    /// The jobs that the running build has beyond the run's threads. It keeps each, with its memory,
    /// until no compiler uses it.
    pub fn over(&self) -> u32 {
        self.growing().map_or(0, |(room, jobs)| {
            room.jobs.saturating_sub(jobs.width.min(self.slots).max(1))
        })
    }

    /// Sets the jobs of the running build.
    pub fn resize(&mut self, jobs: u32) {
        if let Some(turn) = &mut self.turn
            && let Some(Jobs { each, .. }) = turn.grows
        {
            turn.room.jobs = jobs;
            turn.room.bytes = each.saturating_mul(jobs.into());
            turn.unsure = turn.unsure.min(jobs.saturating_sub(1));
        }
    }

    /// The running build is about to be told of the last `more` of its jobs.
    pub fn tells(&mut self, more: u32) {
        if let Some(turn) = &mut self.turn {
            turn.unsure = more;
        }
    }

    /// The running build was told of its jobs.
    pub fn told(&mut self) {
        if let Some(turn) = &mut self.turn {
            (turn.unsure, turn.most) = (0, turn.most.max(turn.room.jobs));
        }
    }

    /// The build of `member`, which has not started, starts with the jobs that it has by now and never
    /// gets others. Those that it may not know of count for no thread, so the run may have given
    /// their threads away. They go back with their memory, and so does what is beyond the run's threads.
    pub(super) fn keeps(&mut self, member: &str) -> Result<Room, String> {
        let turn = self.turn.as_ref().filter(|turn| turn.member == member);
        let turn = turn.ok_or("no build holds the turn that is to keep its jobs")?;
        let known = turn.room.jobs.saturating_sub(turn.unsure);
        self.resize(known.min(self.slots).max(1));
        let turn = self.turn.as_mut().ok_or("the build is gone")?;
        (turn.grows, turn.unsure, turn.most) = (None, 0, turn.room.jobs);
        Ok(turn.room)
    }

    /// The jobs of the running build never change: nothing could tell its compilers.
    pub fn fixed(&mut self) {
        if let Some(turn) = &mut self.turn {
            turn.grows = None;
        }
    }
}

/// The compiler jobs, of `each` bytes, that `bytes` hold.
pub(super) fn jobs_on(bytes: u64, each: u64) -> u32 {
    u32::try_from(bytes / each.max(1)).unwrap_or(u32::MAX)
}
