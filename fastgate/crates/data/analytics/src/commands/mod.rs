//! One row per command a person or an agent ran, with what it cost: where its whole time went, what
//! each target wrote and used, what it reused, and why it failed.
//!
//! The run history keeps a target's last runs. This keeps every command of the days that
//! [`clear`] leaves and adds each one to the sums of its hour and day, so a total over a month does
//! not shrink on a busy day.

mod cause;
mod clear;
mod columns;
mod disk;
mod parts;
mod read;
mod records;
mod short_id;
mod sums;
#[cfg(test)]
pub(crate) mod tests;
mod units;
mod waits;
mod why_ran;
mod would_write;
mod write;
mod wrote;

pub use cause::{Cause, cause_key};
pub use clear::{Cleared, clear, would_clear};
pub use disk::{DiskReading, Last, so_far};
pub use parts::{LANE_WAIT, Parts, Span, extent, is_test, spent_in, split};
pub(crate) use read::duration;
pub use read::{
    Activity, Anchor, Bucket, BuildDay, By, CommandDayRow, DayRow, DiskDay, Find, Listing,
    MOST_BUCKETS, Passed, Place, Read, RecipeDay, Seen, StarterSums, Sums, Today, Window,
    WindowAsk, activity, first_of_version, newest, newest_end, newest_of_checkouts, project_of,
    projects, read, started_in, versions, window,
};
pub use records::{
    BuildUse, Changed, Graph, Kept, Listed, Needs, Proof, Question, Records, SharedBuild, StepCost,
    case_mark, edits_in, passed_before, records, same_work, shared_builds, started_before,
};
pub(crate) use short_id::fill_all;
pub use short_id::{SHORT_ID_LEAST, SHORT_ID_LEN, ShownBy, find, is_short_id};
pub(crate) use short_id::{SHOWN_COLUMNS, shown, shown_columns};
pub use sums::spread;
pub use units::{UnitCost, unit_times};
pub use waits::for_what;
pub use why_ran::WhyRan;
pub use write::{Ended, RecipeTotals, record_ended};

use crate::outcome;
use fastgate_base::rerun_cause::RerunCause;
use fastgate_base::starter::Starter;
use fastgate_base::widths::Widths;
use std::time::Duration;

/// How many days back from today the views read. [`clear`] says how many the store keeps, which a
/// person can set up to this many.
const READ_DAYS: u32 = 365;

/// How many of a project's newest commands are looked through for the last whole pass of a target
/// or a unit.
const NEWEST_FOR_A_PASS: i64 = 1_000;

const NO_CACHE_FLAG: &str = "--no-cache";

/// A number, or why it is unknown. An unmeasured number is never stored or shown as zero.
pub type Measured<T> = Result<T, String>;

/// One finished command.
#[derive(Debug, Clone, PartialEq)]
pub struct Command {
    pub id: String,
    /// Its short ID, which a person copies and every command takes. In a command to write, `None`
    /// has the store work it out. In one read back, `None` means that it came from an export made
    /// before short IDs, because only the machine it came from can tell it.
    pub short_id: Option<String>,
    pub project: String,
    /// When it started, in milliseconds since the Unix epoch.
    pub started_ms: i64,
    /// When the newest uncommitted file had been saved as it started, in the same milliseconds. The
    /// time from there to the start is what an early build could have used. `None` without such a
    /// file, or when nobody knows; [`Self::uncommitted`] tells the two apart.
    pub saved_ms: Option<i64>,
    /// How many files with no commit it had as it started, deleted ones too, but none that Git
    /// ignores. `None` when nobody looked, the answer came too late, or fastgate was older than
    /// 0.7.1.
    pub uncommitted: Option<u32>,
    /// What was asked for: `run`, or `gate`, `lint` or `typecheck` of an older fastgate.
    pub command: String,
    /// Its own arguments, already free of secrets. `None` when they are not known.
    pub args: Option<Vec<String>>,
    /// Who started it.
    pub started_by: Starter,
    pub worktree: String,
    pub commit: Option<String>,
    /// The cases asked for, when the command ran only some. Such a pass says nothing of the rest.
    pub filter: Option<String>,
    pub fastgate: String,
    /// Where its report was written. `None` when it kept none, or was not recorded.
    pub report: Option<String>,
    pub exit: u8,
    /// From the command to its verdict.
    pub whole: Duration,
    /// Where the whole time went; the parts add up to it.
    pub parts: Measured<Parts>,
    /// What held it in the queue the longest.
    pub wait_reason: Option<String>,
    /// The same as one word, as the queue's own report names it.
    pub wait_kind: Option<String>,
    /// That files or the compiler changed while it ran, in one sentence.
    pub edited: Option<String>,
    /// The memory it was granted, which its targets share.
    pub grant_bytes: Option<u64>,
    /// The threads it started on, which its targets share. [`Self::widths`] has what it got later.
    pub grant_threads: Option<u32>,
    /// What it held from its wait in the queue to its end, with the times since it began. `None` for
    /// one without a grant of its own, and when nobody recorded it.
    pub widths: Option<Widths>,
    pub targets: Vec<TargetCost>,
    pub reused: Vec<Reused>,
    /// Those of a gate's lint, typecheck and check. None for a gate of a fastgate before 0.7.1.
    pub units: Vec<UnitCost>,
    pub failures: Vec<Failed>,
    /// What its targets needed, in a listed command. Its [`Records`] write it, so it is ignored in a
    /// command to write. `None` too when it was not asked for, or an older fastgate wrote the
    /// command.
    pub graph: Option<Graph>,
}

impl Command {
    /// How it ended, as its exit code says.
    pub fn result(&self) -> &'static str {
        match self.exit {
            0 => outcome::PASSED,
            1 => outcome::FAILED,
            130 => outcome::INTERRUPTED,
            _ => outcome::NOT_RUN,
        }
    }

    /// How long it was past its wait in line. `None` when it did not say where its time went.
    pub fn past_wait(&self) -> Option<Duration> {
        let parts = self.parts.as_ref().ok()?;
        Some(self.whole.saturating_sub(parts.waited))
    }

    /// Whether nobody knows how many threads it was allowed from its start to its end. So it is for a
    /// run inside another one, whose threads are that one's, and for a run of a fastgate before 0.8.0.
    pub fn lacks_threads(&self) -> bool {
        !self.targets.is_empty() && !self.widths.as_ref().is_some_and(Widths::is_whole)
    }

    /// The threads it was allowed times how long it was allowed them, without its wait in line. Its
    /// processor time is a share of this. Zero for one that ran no target and asked for none, and
    /// `None` when nobody knows.
    pub fn thread_time(&self) -> Option<Duration> {
        match &self.widths {
            Some(widths) => widths.thread_time(self.past_wait()?, self.whole),
            None => {
                (self.grant_threads.is_none() && self.targets.is_empty()).then_some(Duration::ZERO)
            }
        }
    }

    /// Whether it was asked to answer from no pass.
    pub fn asked_for_new_runs(&self) -> bool {
        let mut words = self.args.iter().flatten();
        words.any(|word| word == NO_CACHE_FLAG)
    }

    /// Why `target`, one of its own, ran though an earlier pass could have answered for it. The
    /// command itself can be the reason for all of them, which every version of fastgate kept.
    /// `None`: not recorded, or the target never started.
    pub fn why_ran(&self, target: &TargetCost) -> Option<WhyRan> {
        if target.wall.is_zero() {
            return None;
        }
        // No pass answered for chosen cases before fastgate kept why a target ran.
        let chosen = || self.filter.as_ref().map(|_| WhyRan::new(WhyRan::CHOSEN));
        self.why_new(target.why_ran.as_ref()).or_else(chosen)
    }

    /// The same for `unit`, one of its own. The cases that a command chose are the tests' only.
    pub fn why_unit_ran(&self, unit: &UnitCost) -> Option<WhyRan> {
        match unit.reused || unit.time.is_none() {
            true => None,
            false => self.why_new(unit.why_ran.as_ref()),
        }
    }

    fn why_new(&self, looked: Option<&WhyRan>) -> Option<WhyRan> {
        match self.asked_for_new_runs() {
            true => Some(WhyRan::new(WhyRan::NO_CACHE)),
            false => looked.cloned(),
        }
    }
}

/// What one target that ran cost.
#[derive(Debug, Clone, PartialEq)]
pub struct TargetCost {
    /// `test`, or the name of another step: `lint`, `typecheck` or `check`.
    pub kind: String,
    pub target: String,
    pub status: String,
    /// When its first stage began and its last ended, from the command's start.
    pub span: Option<(Duration, Duration)>,
    /// Zero for a target that never started.
    pub wall: Duration,
    pub cases: Option<Cases>,
    /// The bytes it wrote and the counter that says so. What went to memory is not in them.
    pub writes: Measured<(u64, String)>,
    /// What its compilers wrote to the RAM cache. `None`: not measured.
    pub ram_bytes: Option<u64>,
    /// Why its Cargo build kept its files out of RAM. `None` for a build in RAM and for a target that
    /// Cargo does not build.
    pub ram_skipped: Option<String>,
    pub cpu: Measured<Busy>,
    pub phases: Measured<Phases>,
    /// What it waited for others inside its wall time.
    pub waits: Waits,
    /// What it waited for before its own work began.
    pub held: Held,
    /// What its own look for a pass said. `None`: not recorded, as before 0.7.1, or it did not
    /// look. [`Command::why_ran`] has the whole answer.
    pub why_ran: Option<WhyRan>,
    /// Compact record of recipe output changes vs opened files when a recipe made this target run.
    pub rerun_cause: Option<RerunCause>,
    /// What its own Cargo builds compiled of the workspace, and why. Empty when they compiled
    /// nothing of it.
    pub rebuilt: Vec<fastgate_base::rebuilt::Rebuilt>,
    /// Where its build outputs went and why, when it keeps any.
    pub placement: Option<(String, Option<String>)>,
    pub peak_bytes: Option<u64>,
    /// The memory it held on average while it ran.
    pub average_bytes: Option<u64>,
    pub log: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Cases {
    pub passed: u32,
    pub failed: u32,
    pub skipped: u32,
    /// Not run or not judged.
    pub not_run: u32,
    /// How many of the passed and failed ones an earlier target of the command had judged too.
    /// `None`: not recorded.
    pub overlap: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Busy {
    pub cpu: Duration,
    /// The time none of its processes used a CPU. `None` for a target whose parts ran at once.
    pub waiting: Option<Duration>,
}

/// A target's own phases. `None` means it had no such phase.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Phases {
    pub build: Option<Duration>,
    pub test: Option<Duration>,
    pub lock_wait: Option<Duration>,
}

/// What a target waited for others while it ran. `None`: nobody recorded it, as in every row that
/// fastgate wrote before 0.7.1.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Waits {
    /// How long it waited and ran nothing itself: for a build of the run that serves it too, for a
    /// test slot or memory that other targets of the run held, or until the machine had room to
    /// start its command.
    pub others: Option<Duration>,
}

/// What kept a target from its start. `None`: nobody recorded it, as in every row that fastgate
/// wrote before 0.8.1, or it had no such wait.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Held {
    /// From the grant of the command to the start of the target.
    pub queued: Option<Duration>,
    /// What that was for last, as a word of [`fastgate_base::wait_for::WaitFor`].
    pub queued_for: Option<String>,
    /// How long its commands waited until the machine had room to start them.
    pub room: Option<Duration>,
}

/// A target whose verified pass was reused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reused {
    pub target: String,
    /// The run that earned the pass.
    pub origin: String,
    /// How long that run took. The store works it out as it writes the command, so it is ignored
    /// in a command to write. `None` when no such run is kept any more.
    pub saved: Option<Duration>,
    /// What the target would have written, to the disk and to memory: an estimate from its last
    /// passes, which the store works out too. `None` when it knows no such pass.
    pub saved_bytes: Option<u64>,
}

/// One failing case, or a whole command that could not work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failed {
    pub cause: Cause,
    /// Empty when the whole command could not work.
    pub case_id: String,
    /// `failed`, or `not_run` when nothing could be judged.
    pub status: String,
    pub why: Option<String>,
    /// How many other cases failed the same way, and the first of their names.
    pub same_cause: u32,
    pub same_cases: Vec<String>,
    pub rerun: Option<String>,
    pub log: Option<String>,
}
