//! Every command the store keeps: what each cost, what failed, and the totals of each day.

use super::{BuildDay, Part, RunGraph, ShownBy, WrittenIn};
use fastgate_base::starter::Starter;
use serde::{Deserialize, Serialize};

/// The kept commands, every project.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Commands {
    /// The newest commands of the project `listed` names, newest first. The numbers of the days
    /// count every kept one.
    pub runs: Vec<CommandRun>,
    /// Whose commands `runs` holds, and at most how many.
    #[serde(default)]
    pub listed: Listed,
    /// How many commands dated after today are kept. The clock was ahead when they ran, so no
    /// other number here counts them until their day comes.
    pub ahead: u64,
    /// How many other commands are kept, and when the oldest started.
    pub kept: u64,
    pub oldest_ms: Option<i64>,
    /// The newest days with commands are kept, this many of them.
    pub keep_days: u32,
    /// The causes met last, newest first.
    pub causes: Vec<FailureCause>,
    /// Per day and project, how its commands went.
    pub days: Vec<CommandDay>,
    /// Per day, what each target cost in each worktree.
    pub targets: Vec<TargetDay>,
    /// What those of the last days wrote, added up.
    pub written: Vec<WrittenIn>,
    /// Per day and project, the Cargo builds with their files in RAM, and why the others were not.
    pub builds: Vec<BuildDay>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recipe_cache: Vec<super::RecipeDay>,
    pub read_at_ms: u64,
}

/// Which commands a list holds.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listed {
    /// The project, or `None` for every project.
    pub project: Option<String>,
    /// Projects a live view hides, whose commands and causes take no place here. The sums of the
    /// days hold them. Never written in a document.
    #[serde(skip)]
    pub without: Vec<String>,
    /// At most this many, the newest; 0 when the document does not say.
    pub limit: u64,
}

fn is_false(flag: &bool) -> bool {
    !*flag
}

/// One command, such as one `fastgate run`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandRun {
    pub id: String,
    /// What a person copies to ask about this run, and every command takes. `None`: this document
    /// is from before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_id: Option<String>,
    pub project: String,
    pub worktree: String,
    /// That folder is not there any more, so its commands cannot be run in it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub worktree_gone: bool,
    /// `run`, or `gate`, `lint` or `typecheck` of an older fastgate.
    pub command: String,
    /// `passed`, `failed`, `not_run` or `interrupted`.
    pub result: String,
    pub started_ms: i64,
    pub commit: Option<String>,
    pub filter: Option<String>,
    pub fastgate: String,
    /// From the command to its verdict.
    pub whole_ms: u64,
    /// Where the whole time went. The five add up to it.
    pub parts: Part<CommandParts>,
    /// What held it in the queue, when anything did.
    pub wait_reason: Option<String>,
    /// What it waited for most, in the same words as a waiting run's `kind`. `None` here and in
    /// the three fields below: not recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_kind: Option<String>,
    /// The command's own arguments, after its name, with secrets hidden.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<Vec<String>>,
    /// Who started it, `unknown` when it was not recorded.
    #[serde(default)]
    pub started_by: Starter,
    /// One sentence when files changed while the run went on, so its result is for older code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited: Option<String>,
    /// The memory the command was granted, which its targets share.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant_bytes: Option<u64>,
    /// The threads the command started on, which its targets share.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant_threads: Option<u32>,
    /// The threads it had from then to its end. `None`: nobody knows how they changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_threads: Option<AllowedThreads>,
    pub targets: Vec<TargetCost>,
    pub reused: Vec<ReusedPass>,
    pub failures: Vec<CommandFailure>,
    /// What its targets needed. `None`: the fastgate that ran it did not keep that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph: Option<RunGraph>,
}

/// The threads that a command was allowed while it ran, which can change at any moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AllowedThreads {
    pub least: u32,
    pub most: u32,
    /// Each number of them times how long it had them, without its wait in line, added up. Its
    /// processor time is a share of this.
    pub thread_ms: u64,
}

/// A command's whole time, each moment counted once: as building while anything builds, as
/// testing when only tests run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandParts {
    pub waited_ms: u64,
    pub ready_ms: u64,
    pub built_ms: u64,
    pub tested_ms: u64,
    pub finished_ms: u64,
}

/// What one target cost: a group of tests or another check.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TargetCost {
    /// `test`, `lint`, `typecheck` or `check`.
    pub kind: String,
    pub target: String,
    pub status: String,
    /// When its first stage began and its last ended, from the command's start.
    pub start_ms: Option<u64>,
    pub end_ms: Option<u64>,
    pub wall_ms: u64,
    pub cases: Option<CaseCounts>,
    pub writes: Part<Writes>,
    pub cpu: Part<Cpu>,
    pub phases: Part<TargetPhases>,
    /// Where its build outputs went, and why, when it keeps any.
    pub placement: Option<String>,
    pub placement_reason: Option<String>,
    pub peak_bytes: Option<u64>,
    /// The memory it held on average while it ran, when it was measured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub average_bytes: Option<u64>,
    /// What its compilers wrote to the RAM cache, which `writes` does not hold. `None`: not
    /// measured.
    pub ram_bytes: Option<u64>,
    /// Why its Cargo build kept its files out of RAM. `None` for a build in RAM, and for a target
    /// that Cargo does not build.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ram_skipped: Option<String>,
    pub log: Option<String>,
    /// Why it ran though an earlier pass could have answered for it, in a few words. `None`: not
    /// recorded, or it never started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why_ran: Option<String>,
    /// What it waited for before its own work began.
    #[serde(default, skip_serializing_if = "Held::is_empty")]
    pub held: Held,
}

impl TargetCost {
    /// The kind of a target with tests.
    pub const TEST: &str = "test";

    /// Not so for what was still to come when its run ended.
    pub fn started(&self) -> bool {
        self.status != crate::outcome::NOT_RUN || self.wall_ms > 0
    }

    /// The part of its time that came once `build` was there: of one that made it or waited for it
    /// its tests. `None`: nobody recorded when it ended.
    pub fn after_build(&self, build: &super::SharedBuild) -> Option<u64> {
        let left = self.end_ms?.saturating_sub(build.end_ms());
        Some(left.min(self.wall_ms))
    }
}

/// What kept a target from its start. `None`: not recorded, or it had no such wait.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Held {
    /// How long it stood in the run's own line, once the run had its room on the machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queued_ms: Option<u64>,
    /// What for, as a word of [`fastgate_base::wait_for::WaitFor`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queued_for: Option<String>,
    /// How long its commands waited for room to start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_ms: Option<u64>,
}

impl Held {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaseCounts {
    pub passed: u32,
    pub failed: u32,
    pub skipped: u32,
    /// Not run or not judged.
    pub not_run: u32,
    /// How many of the passed and failed ones an earlier target of the command had judged too.
    /// `None`: not recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlap: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Writes {
    pub bytes: u64,
    /// The counter that says so.
    pub source: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cpu {
    pub cpu_ms: u64,
    /// The time none of its processes used a CPU, or `None` when its parts ran at once.
    pub waiting_ms: Option<u64>,
}

/// `None` is a phase the target did not have.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetPhases {
    pub build_ms: Option<u64>,
    pub test_ms: Option<u64>,
    pub lock_wait_ms: Option<u64>,
}

/// A target whose earlier pass was used in place of a run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReusedPass {
    pub target: String,
    /// The run that earned the pass.
    pub origin: String,
    /// How long that run took, or `None` when no such run is kept any more.
    pub saved_ms: Option<u64>,
    /// What the target would have written, to the SSD and to RAM: the middle of its last ten
    /// passes, or of as many as there are. `None` when none is known.
    pub saved_bytes: Option<u64>,
}

/// One failing test of a command, or a whole target or command that could not work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandFailure {
    pub target: String,
    /// `None` when no single test failed.
    pub case_id: Option<String>,
    /// `failed`, or `not_run` when nothing could be judged.
    pub status: String,
    pub why: Option<String>,
    pub location: Option<String>,
    /// The first lines of the cause.
    pub cause: Vec<String>,
    /// The other tests that failed the same way: how many, and the first of them.
    pub same_cause: u32,
    pub same_cases: Vec<String>,
    pub rerun: Option<String>,
    pub log: Option<String>,
}

/// Equal failures of every kept command, as one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailureCause {
    pub project: String,
    /// The same for equal causes in one project.
    pub key: String,
    pub target: String,
    pub location: Option<String>,
    pub cause: Vec<String>,
    pub now: CauseState,
    pub first_ms: i64,
    /// The commit it was first met at, while that command is kept.
    pub first_commit: Option<String>,
    pub last_ms: i64,
    /// The run that met it first, and its version of fastgate; `None` when the store no longer
    /// keeps that run.
    #[serde(default)]
    pub first: Option<ShownBy>,
    /// How many commands met it, and the newest of them.
    pub commands: u32,
    pub last_command: String,
    /// The same of the newest one; `None` in a document of an older fastgate.
    #[serde(default)]
    pub last: Option<ShownBy>,
    /// The tests that met it in the newest one: how many, and the first of them.
    pub case_count: u32,
    pub cases: Vec<String>,
    pub rerun: Option<String>,
    pub log: Option<String>,
    /// The worktrees it was met in, newest first.
    pub places: Vec<CausePlace>,
}

/// Where a cause stands now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CauseState {
    /// In some worktree nothing has passed since it failed.
    Failing,
    /// The same, for work that could not run at all.
    NotRun,
    /// It passes now, and has come back after a pass before.
    Sometimes,
    Passes,
    /// Every worktree it was met in is gone, so nothing can say.
    Gone,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CausePlace {
    pub worktree: String,
    pub last_ms: i64,
    /// When the same work last passed here, before or after the failure, and at which commit.
    pub passed_ms: Option<i64>,
    pub passed_commit: Option<String>,
    /// How many times it came back here after a pass, among its newest 20 failures here.
    pub came_back: u32,
    /// The folder is no longer there.
    pub gone: bool,
}

/// How one project's commands went on one day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandDay {
    /// Days before today.
    pub age: u32,
    pub project: String,
    /// They were given `--filter` or `--case`. A day with both kinds has a row of each.
    pub narrowed: bool,
    pub passed: u32,
    pub failed: u32,
    pub not_run: u32,
    pub interrupted: u32,
    /// How long the commands took, without those that were stopped or could not run.
    pub whole: Spread,
    /// The sum of every command's parts, without the stopped ones and the `parts_unknown` that could
    /// not say.
    pub parts: CommandParts,
    pub parts_unknown: u32,
}

/// What one target cost in one worktree on one day, narrowed runs apart. Each sum leaves out the
/// runs that its `_unknown` counts, so it is a floor while that is not zero.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetDay {
    /// Days before today, and the day itself.
    pub age: u32,
    pub day: String,
    pub project: String,
    /// `test`, `lint`, `typecheck` or `check`.
    pub kind: String,
    pub target: String,
    pub worktree: String,
    /// Its runs were given `--filter` or `--case`. A day with both kinds has a row of each.
    pub narrowed: bool,
    pub runs: u64,
    pub failed: u64,
    pub wall_ms: u64,
    /// The runs that used an earlier pass, which `runs` does not count, and the time that saved.
    pub reused: u64,
    pub saved_ms: u64,
    pub saved_unknown: u64,
    pub write_bytes: u64,
    pub write_unknown: u64,
    /// What its compilers wrote to the RAM cache, which `write_bytes` does not hold.
    pub ram_bytes: u64,
    pub ram_unknown: u64,
    /// What its reused passes would have written, an estimate, and how many of them it lacks.
    pub saved_bytes: u64,
    pub saved_bytes_unknown: u64,
    pub cpu_ms: u64,
    pub cpu_unknown: u64,
    /// The wall time of the runs whose processor time is in `cpu_ms`. `None`: not recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_wall_ms: Option<u64>,
    pub build_ms: u64,
    pub test_ms: u64,
    pub phases_unknown: u64,
    /// The wall time of the runs in `build_ms` and `test_ms`, when some are not. `None` with
    /// `phases_unknown` over 0: not recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phases_wall_ms: Option<u64>,
    /// The commit of the day's first run.
    pub first_commit: Option<String>,
    /// How long the passes of the whole target took.
    pub full: Spread,
}

/// Times as counts per value, ascending: each value is the middle of a log-scale bucket about 2%
/// wide, within about 1% of every time it counts. Its size grows with the buckets, not the runs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Spread(Vec<SpreadBucket>);

/// One value of a spread and how many times it counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpreadBucket {
    pub ms: u64,
    pub n: u64,
}

impl Spread {
    /// The spread of `values`, each counted as itself.
    pub fn of(values: impl IntoIterator<Item = u64>) -> Self {
        let mut out = Self::default();
        for ms in values {
            out.count_as(ms, 1);
        }
        out
    }

    /// Adds every count of `other`.
    pub fn add(&mut self, other: &Self) {
        for b in &other.0 {
            self.count_as(b.ms, b.n);
        }
    }

    /// Counts `ms` `n` more times.
    pub fn count_as(&mut self, ms: u64, n: u64) {
        if n == 0 {
            return;
        }
        match self.0.binary_search_by_key(&ms, |s| s.ms) {
            Ok(at) => self.0[at].n += n,
            Err(at) => self.0.insert(at, SpreadBucket { ms, n }),
        }
    }

    /// Counts every time it counts as `ms` instead.
    pub fn set_all(&mut self, ms: u64) {
        let n = self.count();
        self.0.clear();
        self.count_as(ms, n);
    }

    /// Keeps the `most` shortest times it counts.
    pub fn truncate(&mut self, most: u64) {
        let mut left = most;
        for b in &mut self.0 {
            b.n = b.n.min(left);
            left -= b.n;
        }
        self.0.retain(|b| b.n > 0);
    }

    pub fn buckets(&self) -> &[SpreadBucket] {
        &self.0
    }

    /// How many times it counts.
    pub fn count(&self) -> u64 {
        self.0.iter().map(|b| b.n).sum()
    }

    /// The times added up, each as its bucket's middle.
    pub fn total_ms(&self) -> u64 {
        self.0.iter().map(|b| b.ms.saturating_mul(b.n)).sum()
    }

    /// The time `percent` in 100 are at or under, by nearest rank. `None` when it counts none.
    pub fn rank(&self, percent: u64) -> Option<u64> {
        let place = (self.count() * percent).div_ceil(100).max(1);
        let mut seen = 0;
        self.0.iter().find_map(|b| {
            seen += b.n;
            (seen >= place).then_some(b.ms)
        })
    }
}

#[cfg(test)]
mod spread_tests {
    use super::Spread;

    #[test]
    fn a_spread_ranks_as_the_list_of_its_values_would() {
        let hundred = Spread::of(1..=100);
        assert_eq!((hundred.rank(50), hundred.rank(95)), (Some(50), Some(95)));
        let mut s = Spread::of([9, 1, 5]);
        assert_eq!(s.rank(50), Some(5));
        s.add(&Spread::of([5, 5]));
        assert_eq!((s.count(), s.buckets().len(), s.total_ms()), (5, 3, 25));
        assert_eq!(Spread::default().rank(50), None);
    }
}
