//! What a selection returns: the targets to run, the targets covered by them, what happened to each
//! changed path, and the reason behind every choice.

use crate::boundary::Tracking;
use crate::select::hand::Reasons;
use crate::select::model::{Model, Pattern, Rung};
use std::collections::{BTreeMap, BTreeSet};

/// The changed paths selection reads.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Changes {
    /// Paths relative to the project root, with `/` between folders.
    pub paths: Vec<String>,
    /// Changed paths outside the project root, relative to the git top level. No boundary can own them.
    pub outside: Vec<String>,
    /// Those of `paths` that Git does not track. Every other path counts as tracked.
    pub untracked: BTreeSet<String>,
}

impl Changes {
    /// What Git says of one of `paths`.
    pub fn tracking(&self, path: &str) -> Tracking {
        Tracking::of(self.untracked.contains(path))
    }
}

/// A path given on its own, such as to `--explain`, placed against the project root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// Under the project root, relative to it.
    Inside(String),
    /// Outside the project root: relative to it starting with `../`, or absolute.
    Outside(String),
}

impl Place {
    /// Places a path relative to the project root, by its text alone: `.` is dropped and `..` steps
    /// up, so a path that climbs above the root is outside. `None` for an absolute path, which only
    /// the caller can make relative, and for a path that names the root itself.
    pub fn of(path: &str) -> Option<Self> {
        if path.starts_with('/') {
            return None;
        }
        let mut parts: Vec<&str> = Vec::new();
        let mut above = 0;
        for part in path.split('/') {
            match part {
                "" | "." => {}
                ".." if parts.pop().is_none() => above += 1,
                ".." => {}
                name => parts.push(name),
            }
        }
        if parts.is_empty() {
            return None;
        }
        let rest = parts.join("/");
        Some(if above == 0 {
            Self::Inside(rest)
        } else {
            Self::Outside(format!("{}{rest}", "../".repeat(above)))
        })
    }
}

/// A rule as a reason names it: its place in the rule list and the glob that matched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleRef {
    /// The rule's index in the model's rule list, from 0.
    pub index: usize,
    /// The glob of the rule that matched, with its own place in the file.
    pub pattern: Pattern,
}

/// Why one target is in a plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    /// A native tool configuration file changed.
    ToolConfig,
    /// The target's `reads` matched the path, whatever the path's owner.
    Reads { pattern: Pattern },
    /// The path builds or serves the test database `database` that the target's cases run on,
    /// whatever the path's owner. It reaches nothing else, so it narrows no other target.
    Database { database: String, pattern: Pattern },
    /// The path's owner is the target, or reaches it. `via` is each `reaches` step after the owner,
    /// ending with the target, so it is empty when the owner is the target itself. `@default` is a
    /// step of its own.
    Owner {
        rule: RuleRef,
        owner: String,
        via: Vec<String>,
    },
    /// The path's owner, or a group the owner reaches, selects the target directly. `via` is as for
    /// [`Why::Owner`].
    Selects {
        rule: RuleRef,
        owner: String,
        via: Vec<String>,
    },
    /// An input cannot be compared with a previous run, so its consumers must run.
    UnverifiedInput,
    /// The target's pass counts a file that Git never lists, so Git cannot show an edit to it,
    /// and the target is looked up. `path` is the file, or the changed path that led there.
    /// `kept_by` is the `.fastignore` line that keeps an ignored file the target may read.
    Unseen {
        by: Unseen,
        kept_by: Option<Pattern>,
    },
    /// A tracked symbolic link changed, so every automatic target on the rung is selected.
    TrackedLinkChanged,
    /// The Git index marks the path skip-worktree or assume-unchanged, so Git's diff can hide an
    /// edit, and every automatic target on the rung is selected.
    HiddenIndexEntry,
    /// Cargo's workspace graph reaches a package checked by this target.
    CargoGraph {
        from: Option<String>,
        package: String,
    },
    /// The Rust target says that `package` reads the changed data file, which `from` holds.
    CargoReader {
        from: Option<String>,
        package: String,
        pattern: Pattern,
    },
    /// The changed file takes every package of a Rust target that says who reads its data files.
    CargoEvery { because: &'static str },
    /// Cargo's inventory could not be read, so include the automatic Rust target.
    CargoGraphUnavailable,
    /// No change set was given: the full run is every default target.
    FullRun,
    /// The target is a check unit that follows `name`, which the changes selected or reached.
    Follows { name: String },
}

/// What no rule or read of the config leads from: how a target's pass counts a file that Git never
/// lists, or a changed path, and that the target is not green.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Unseen {
    /// The config names ignored files for the target, so a new one may count.
    Declared,
    /// A file the pass counts is not as the pass recorded it.
    Moved,
    /// The changed path lies behind a link that the pass counts.
    Linked,
    /// The pass of every target counts the changed path.
    Everywhere,
    /// The pass counts every listed file in the target's reach, and the changed path is there.
    Reach,
    /// A build of the target read the changed path, which its boundaries and reads leave out.
    Compiled,
    /// No change leads there, and nothing says that the target is green: its last end in this
    /// checkout was not. `since_ms` is when the first of those ends was, in milliseconds since 1970.
    NotGreen { since_ms: i64 },
}

/// A path or input label with no earlier state and the targets that consume it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnverifiedInput {
    pub label: String,
    pub targets: BTreeSet<String>,
}

/// One reason: a changed path, when there is one, and why it led here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reason {
    pub path: Option<String>,
    pub why: Why,
}

/// A target in a plan, with every reason that put it there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Planned {
    pub name: String,
    pub reasons: Vec<Reason>,
}

/// A selected target that does not run, because a target it names in `covered-by` runs its work.
/// It keeps its own reasons, so a later results cache can keep its inputs in the covering target's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Covered {
    pub target: Planned,
    pub by: String,
}

/// What happened to one changed path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fate {
    /// A rule gave the path an owner.
    Owned { rule: RuleRef, owner: String },
    /// A rule ignores the path. A target's `reads` may still select it.
    Ignored { rule: RuleRef },
    /// No rule matched the path.
    Unowned,
    /// The path is outside the project root.
    OutsideRoot,
}

/// One changed path: its fate, the targets whose `reads` matched it, and the later rules that
/// also matched it but lost to the first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathTrace {
    pub path: String,
    pub fate: Fate,
    /// Other boundaries that consume the same file.
    pub also_owned: Vec<(RuleRef, String)>,
    pub readers: Vec<(String, Pattern)>,
    /// The targets whose test database the path builds or serves, each with the database's name
    /// and the input or command word that matched.
    pub databases: Vec<(String, String, Pattern)>,
    pub shadowed: Vec<RuleRef>,
}

impl PathTrace {
    /// Leaves out the readers and databases of the targets on another rung.
    pub(in crate::select) fn keep_rung(&mut self, model: &Model, rung: Rung) {
        let kept = |name: &str| model.targets[name].rung == rung;
        self.readers.retain(|(name, _)| kept(name));
        self.databases.retain(|(name, ..)| kept(name));
    }

    /// Each target whose test database the path builds or serves, with the reason that says so.
    pub fn database_reasons(&self) -> impl Iterator<Item = (String, Reason)> + '_ {
        self.databases.iter().map(|(target, database, pattern)| {
            let why = Why::Database {
                database: database.clone(),
                pattern: pattern.clone(),
            };
            let path = Some(self.path.clone());
            (target.clone(), Reason { path, why })
        })
    }
}

/// Which case of the selection produced the plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// No change set was given: every default target.
    FullRun,
    /// The changes selected these targets.
    Selected,
    /// Every changed path was ignored and no target reads one: nothing to run, and a run passes.
    AllIgnored,
    /// No path changed: nothing to run, and a run exits 3, because nothing was checked.
    NothingChanged,
}

impl Outcome {
    /// The exit code a run takes before any target runs: 0 when every path was ignored, because
    /// the config says nothing reads them, and 3 when no path changed, because nothing was checked.
    /// `None` when targets run, so their results decide.
    pub const fn run_exit(self) -> Option<u8> {
        match self {
            Self::AllIgnored => Some(0),
            Self::NothingChanged => Some(3),
            Self::FullRun | Self::Selected => None,
        }
    }
}

/// What a run would do, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub outcome: Outcome,
    /// The targets to run, in name order.
    pub run: Vec<Planned>,
    /// Selected targets that do not run, because a covering target runs.
    pub covered: Vec<Covered>,
    /// What selects the targets that this plan does not take, each of which runs by name alone. A
    /// command that names one takes it from here.
    pub(in crate::select) by_name: Reasons,
    /// Why this is the full run, and empty for a plan that changes made. Every default unit of a
    /// check rung then runs, for these reasons.
    pub(in crate::select) full_run: Vec<Reason>,
    /// Every changed path, in the order given, with its fate.
    pub paths: Vec<PathTrace>,
    /// Every target and group a changed path reached, with the paths that reached it: each owner,
    /// every name its `reaches` lead to, opt-in ones included, each target a `selects` group picks,
    /// and each target whose `reads` matched. A check rung's units follow these names.
    pub reached: BTreeMap<String, BTreeSet<String>>,
    /// The targets that a file which Git never lists reached through another one, so nothing may
    /// narrow them.
    pub led: BTreeSet<String>,
    /// Native checker packages reached through Cargo dependencies.
    pub cargo_checks: BTreeMap<String, Vec<Reason>>,
}

impl Plan {
    /// The names of the targets to run.
    pub fn run_names(&self) -> impl Iterator<Item = &str> {
        self.run.iter().map(|p| p.name.as_str())
    }

    /// The names that have a reason to run and that this plan does not take. Those of another rung
    /// are among them.
    pub fn left_to_a_name(&self) -> impl Iterator<Item = &str> {
        self.by_name.keys().map(String::as_str)
    }

    /// Takes the picked targets out again: those that run and those covered.
    pub(in crate::select) fn take_picked(&mut self) -> Reasons {
        let covered = self.covered.drain(..).map(|c| c.target);
        let picked = self.run.drain(..).chain(covered);
        picked.map(|target| (target.name, target.reasons)).collect()
    }

    /// Takes out what selects every target, also those that run by name alone.
    pub(in crate::select) fn take_all(&mut self) -> Reasons {
        let mut all = std::mem::take(&mut self.by_name);
        all.extend(self.take_picked());
        all
    }
}
