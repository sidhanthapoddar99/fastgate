//! The long work of a run: builds and suites, which stand in line by their place.

use super::build::jobs_on;
use super::{Answer, Grows, Jobs, Lack, Long, Room, Table, Turn};

impl Table {
    pub(super) fn long(
        &mut self,
        member: &str,
        (place, work): (u32, Long),
        passes: bool,
    ) -> Result<Answer, String> {
        let asked = work;
        let work = self.fundable(member, work)?;
        // A call that also runs what it builds, as one of doctests.
        if matches!(work, Long::Build { slots: 1.., .. }) && self.held.contains(member) {
            return Ok(Answer::Wait(Lack::Threads));
        }
        let waits = self
            .line
            .entry(place)
            .or_insert_with(|| (member.to_owned(), work, passes));
        if waits.0 != member {
            return Err(format!("two pieces of long work wait at place {place}"));
        }
        (waits.1, waits.2) = (work, passes);
        let room = self.fits(work, true);
        let Some(room) = room.filter(|_| self.may_start(place, work, passes)) else {
            return Ok(Answer::Wait(self.lacks(place)));
        };
        self.line.remove(&place);
        match work {
            Long::Build {
                width,
                each,
                beside,
                ..
            } => {
                let due = self.compiles(width, (each, beside));
                self.turn = Some(Turn {
                    member: member.to_owned(),
                    room,
                    grows: grows(asked).map(|width| Jobs {
                        width,
                        each,
                        beside,
                    }),
                    most: room.jobs,
                    due,
                    unsure: 0,
                });
                // It waited for them once, so no later build does again.
                self.silent.retain(|silent, _| *silent > place);
            }
            Long::Suite { .. } => drop(self.suites.insert(member.to_owned(), room)),
        }
        Ok(Answer::Granted(room))
    }

    /// What the long work at `place` waits for: what the first in line up to there lacks, because
    /// that one goes before it.
    fn lacks(&self, place: u32) -> Lack {
        let mut line = self.line.range(..=place).map(|(_, (_, work, _))| *work);
        match line.find(|work| self.fits(*work, true).is_none()) {
            Some(Long::Suite { slots, .. }) if slots <= self.free(true).slots => Lack::Memory,
            _ => Lack::Threads,
        }
    }

    /// `work` as this run can ever fund it, or why it cannot.
    fn fundable(&self, member: &str, work: Long) -> Result<Long, String> {
        match work {
            Long::Build { each, .. } if self.allowance.memory < each => Err(format!(
                "the run's memory cannot fund one compiler job ({} MiB)",
                each >> 20
            )),
            // One target builds one thing at a time, so it kept this one itself, because it could
            // not show that build ended.
            Long::Build { .. } if self.turn.as_ref().is_some_and(|turn| turn.member == member) => {
                Err("the processes of an earlier build could not be shown to have ended".into())
            }
            // A build of no width still compiles, with one job, and none starts wider than the run
            // is by then.
            Long::Build {
                width,
                slots,
                each,
                beside,
                yields,
                grows,
            } => Ok(Long::Build {
                width: width.min(self.slots).max(1),
                slots: slots.min(self.slots),
                each,
                beside,
                yields,
                grows,
            }),
            Long::Suite { .. } if self.suites.contains_key(member) => {
                Err("a suite took its room twice".into())
            }
            Long::Suite {
                slots,
                processes,
                each,
            } => Ok(Long::Suite {
                slots: slots.min(self.slots),
                processes,
                each,
            }),
        }
    }

    /// Whether the long work at `place`, whose room is free, may take it before all that waits.
    fn may_start(&self, place: u32, work: Long, passes: bool) -> bool {
        let kept = self.keeper().is_none_or(|(first, keeps)| {
            first == place || passes && is_suite(work) && is_suite(keeps)
        });
        kept && !self.barred(place, work, passes)
    }

    /// Whether something earlier keeps the long work at `place` from starting, although its room is
    /// free. A suite takes no room that an earlier suite in line waits for, although something longer
    /// than a case holds the rest of it now. A build gives way to an earlier target that may be about
    /// to build, and does not pass an earlier build that does so.
    fn barred(&self, place: u32, work: Long, passes: bool) -> bool {
        let mut earlier = self.line.range(..place);
        match work {
            Long::Suite { .. } => !passes && earlier.any(|(_, (_, waits, _))| is_suite(*waits)),
            Long::Build { .. } => {
                self.gives_way(place, work)
                    || earlier.any(|(place, (_, waits, _))| self.gives_way(*place, *waits))
            }
        }
    }

    /// Whether `work` is a build that still yields, while a target before `place` is silent.
    fn gives_way(&self, place: u32, work: Long) -> bool {
        let silent = || self.silent.range(..place).next().is_some();
        matches!(work, Long::Build { yields: true, .. }) && silent()
    }

    /// The long work that keeps the room that comes free: the first in line that could start if
    /// the running cases alone ended. What is barred could not, so it keeps nothing.
    pub(super) fn keeper(&self) -> Option<(u32, Long)> {
        let mut line = self.line.iter().map(|(place, waits)| (*place, waits));
        line.find(|(place, (_, work, passes))| {
            self.fits(*work, false).is_some() && !self.barred(*place, *work, *passes)
        })
        .map(|(place, (_, work, _))| (place, *work))
    }

    /// A one-slot doctest call borrows the build turn only until a regular call asks.
    pub fn build_waiting(&self) -> bool {
        self.line
            .values()
            .any(|(_, work, _)| matches!(work, Long::Build { .. }))
    }

    /// A one-slot call stays charged as a launch until its processes are gone.
    pub(super) fn build_busy(&self) -> bool {
        self.turn.is_some() || self.cases.values().any(|room| room.jobs != 0)
    }

    /// The room that `work` takes, if that is free now, or once no case runs when not `now`.
    fn fits(&self, work: Long, now: bool) -> Option<Room> {
        let free = self.free(now);
        let room = match work {
            Long::Suite {
                slots,
                processes,
                each,
            } => Room {
                slots,
                bytes: self.suite_bytes(processes, each),
                ..Room::default()
            },
            Long::Build { .. } if self.build_busy() => return None,
            Long::Build {
                width,
                slots: 0,
                each,
                beside,
                grows,
                ..
            } => {
                let all = self.compiles(width, (each, beside));
                // A case can wait for minutes and use no core, so the build waits for none that runs.
                let jobs = match grows {
                    Grows::Surely => all.min(jobs_on(free.bytes, each)),
                    Grows::Perhaps | Grows::No => all,
                };
                Room {
                    bytes: u64::from(jobs) * each,
                    jobs,
                    ..Room::default()
                }
            }
            // A call that runs doctests keeps the turn and the width it starts with until they end.
            // So it waits for half of what it could get once no case runs, as a suite of a fixed
            // width does. What a suite holds may stay in use for long, so it does not count.
            Long::Build {
                width,
                slots,
                each,
                beside,
                ..
            } => {
                let jobs = |free: Room| {
                    self.build_jobs(width.min(slots).min(free.slots), free.bytes, (each, beside))
                };
                let least = jobs(self.free(false)).div_ceil(2);
                let jobs = Some(jobs(free)).filter(|jobs| *jobs >= least)?;
                Room {
                    slots: jobs,
                    bytes: u64::from(jobs) * each,
                    jobs,
                    ..Room::default()
                }
            }
        };
        let some = !matches!(work, Long::Build { .. }) || room.jobs > 0;
        let slots = match work {
            Long::Suite { .. } => free.slots.saturating_sub(self.rust_kept()),
            Long::Build { .. } => free.slots,
        };
        (some && room.slots <= slots && room.bytes <= free.bytes).then_some(room)
    }

    /// The memory of `processes` that take at most `each` bytes, or all the run has.
    fn suite_bytes(&self, processes: u32, each: u64) -> u64 {
        let all = self.allowance.charge(each).saturating_mul(processes.into());
        all.min(self.allowance.memory)
    }
}

/// The most jobs that a build asks for, when they can change while it runs. A call that also runs
/// what it builds holds a slot for each job, and those tests know the width they started with.
fn grows(work: Long) -> Option<u32> {
    match work {
        Long::Build {
            width,
            slots: 0,
            grows: Grows::Perhaps | Grows::Surely,
            ..
        } => Some(width),
        _ => None,
    }
}

fn is_suite(work: Long) -> bool {
    matches!(work, Long::Suite { .. })
}
