//! The run's reused verdicts: an unchanged target of any runner answers from its last pass. No cache fault can replace the runner's judgment.

mod after_steps;
mod always;
mod answered;
mod apart;
mod around;
mod behind;
mod boundary;
mod build_folders;
pub mod built_beside;
mod cargo_advice;
mod check;
mod checks;
mod compiled;
mod containers;
mod created;
mod decide;
mod filtered;
mod graph;
mod handoff;
mod held;
mod inside;
mod key;
mod known;
mod left;
mod looked;
mod mark;
mod mise;
mod miss;
pub(crate) mod named;
mod narrowed;
mod outside;
mod permit;
pub mod preparation;
pub mod preparation_note;
mod programs;
mod proof;
mod python;
mod reach;
mod recipes;
mod resources;
pub(crate) use behind::{Behind, checkout, counts_every_file, service_files, with_depended};
pub use behind::{
    Look, check_recipes, check_recipes_in, check_scripts, check_scripts_in, hidden_by, look,
    look_names, moved, trusted_reads, trusted_reads_in,
};
pub use reach::built_in;
pub(crate) use reach::{inner_tools, resource_calls, resource_scripts, shell_source};
pub(crate) use resources::{
    ending_files, portable_settings, preparation_inputs, resource_names, service_folders,
};
mod rewrites;
mod self_selecting;
mod settings;
mod shadow;
mod snapshot;
mod suites;
mod told;
mod tools;
pub use tools::rustup_deciding_folder;
pub mod unsettled;
mod waiting;
mod words;
mod wrappers;
mod writer;

pub use after_steps::Content;
use after_steps::{IgnoredLook, Start};
pub use always::{Always, DAY, always_runs};
pub use answered::{Answer, Answered, Asked, Moved};
pub(crate) use around::{started, unsaid};
pub use boundary::{Audit, Unclaimed, compiled_warning, ctest_warning, platform_warning};
pub use checks::{Check, Checked, Coverage, covered};
pub use decide::{Decided, Reused};
pub use filtered::Filters;
pub use handoff::{BeforeHandoff, Handed, SealedFile};
pub(crate) use held::Held;
pub use inside::{LeadsBack, answer as answer_inside};
pub use known::Known;
pub use mark::Mark;
pub use miss::{NO_MATCH, NONE_HERE};
pub(crate) use named::paths as named_paths;
pub use permit::fresh_steps;
pub(crate) use permit::tool_replay;
pub use reach::check_data_names;
pub use resources::{DeferredPass, check_resource_inputs, resource_changes};
pub use settings::{moved as moved_settings, no_settings};
pub use shadow::{Agreement, Binary, LastPass, Shadow};
pub use suites::check_suite_reads;
pub(crate) use tools::Probes;
pub(crate) use tools::managers::Managers;
pub(crate) use tools::{NO_ANSWER, ask_managers_within};
pub use tools::{SharedMetadata, Told, Waited, ask_managers, limit as ask_limit, run as ask_tool};
pub(crate) use words::each as each_word;

use crate::language::Languages;
use crate::session::{Report, TargetReport, ended_red, run_redactor};
use crate::verdict::TargetStatus;
use boundary::Withheld;
use check::Checks;
use fastgate_cache::{
    Unkeyable,
    declared::{Listing, Place},
    files::Files,
    graph::Builds,
    input::InputStamp,
    ordinary::{
        Attempt, NotStored, PassKeys, Passes, Results, VerdictKey, VerdictNote, VerdictPass,
        VerdictState, ignored::Baseline,
    },
};
use fastgate_diag::Diagnostic;
use fastgate_store::{Area, Home, ProjectId};
use fastgate_workspace::{
    config::{JobId, LoadOptions, Loaded, Run as TargetRun},
    git::Repo,
};
use proof::Proved;
use serde::{Deserialize, Serialize};
use snapshot::Snapshot;
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};
use writer::Writer;

/// The load options the process gives now, so a decision can confirm the config did not change
/// under the run.
pub type Reload<'a> = Box<dyn Fn() -> Option<LoadOptions> + 'a>;

/// What one run's verdict decisions need: its config, home, project, run ID and run folder, the
/// languages that derive a target's own inputs.
pub struct Scope<'a> {
    pub loaded: &'a Loaded,
    /// The runs of the Rust targets that the run narrows, in place of the config's.
    pub scoped: &'a BTreeMap<String, TargetRun>,
    /// The cases that the run keeps to.
    pub filters: Filters,
    pub home: &'a Home,
    pub project: &'a ProjectId,
    pub run_id: &'a str,
    pub dir: &'a fastgate_base::fs::claimed::Claimed,
    pub languages: &'a Languages<'a>,
    /// Run every target fresh, and record which ones a verified pass would have let the run skip.
    pub shadow: bool,
    /// The checkout that holds the project root, as the command opened it.
    pub repo: Repo,
}

/// Gets what a run waits for while it installs a tool.
pub type TellsTools<'a> = Box<dyn Fn(String) + 'a>;

pub struct Run<'a> {
    loaded: &'a Loaded,
    scoped: &'a BTreeMap<String, TargetRun>,
    filters: Filters,
    languages: &'a Languages<'a>,
    answers: tools::Answers,
    resources: resources::Batch,
    recipes: recipes::Batch<'a>,
    selecting: bool,
    sources: reach::Sources,
    redactor: std::sync::OnceLock<crate::process::redact::Redactor>,
    /// The environment each step starts with, by step name, read once per run.
    step_environments: std::sync::Mutex<around::StepEnvironments>,
    reload: Reload<'a>,
    run_id: &'a str,
    /// The run that the marks of a start and of a red end name: that of a worker's coordinator, or
    /// this one.
    invocation: &'a str,
    dir: &'a fastgate_base::fs::claimed::Claimed,
    configs: Vec<PathBuf>,
    store: Results,
    /// The checkout, opened once, and where its index and its hints are. Every snapshot looks
    /// through it.
    place: Arc<Place<'a>>,
    /// The last look at the checkout's files. The next decision asks only what moved since.
    files: Option<Arc<Files>>,
    /// The targets with a key, so that every word of their scripts was read and names no recipe that
    /// they forget.
    read: BTreeSet<String>,
    common_git_dir: PathBuf,
    /// The repository's other worktrees, asked of Git once and only for a target that has no run on
    /// record here.
    worktrees: std::sync::OnceLock<Vec<miss::Worktree>>,
    checkout_id: CheckoutIdentity,
    /// The steps that the `parts` target running a target needs, by that target's name.
    above: BTreeMap<String, Vec<String>>,
    /// The targets a serial run looked up, each once.
    looked: BTreeSet<String>,
    /// The parts that ran fresh. A run's report holds only what they add up to.
    leaves: Vec<TargetReport>,
    /// The checks that a tool makes, and what each that ran fresh to its end went over.
    checked: BTreeMap<String, Check>,
    coverage: BTreeMap<String, Coverage>,
    pending: BTreeMap<String, Pending>,
    decisions: BTreeMap<String, (Option<VerdictKey>, VerdictNote)>,
    /// The targets whose fresh pass this run stored.
    stored: BTreeSet<String>,
    /// `Some` in shadow mode, which reuses nothing.
    shadow: Option<shadow::Ledger>,
    /// Which matching passes are run fresh to verify them.
    checks: Checks,
    /// Whether this run only asks if passes that it already used or stored still match. A
    /// declaration that nobody committed keeps a pass from answering, and says nothing of that.
    confirms: bool,
    /// What to tell a person about the passes that did not hold or cannot be stored.
    wrong: Vec<Diagnostic>,
    contracts: boundary::Contracts,
    /// The targets whose matching pass is always run fresh to verify it.
    drawn: BTreeSet<String>,
    /// Shared setup evidence is separate from the bounded diagnostic notes.
    revisions: Option<preparation::Revisions>,
    /// Why the last look at a target gave no key, though no input may have changed: it has none by
    /// nature, such as with a missing container image, or a tool did not say what the key holds.
    keyless: unsettled::Unsettled,
    preparation: BTreeMap<String, fastgate_cache::ordinary::PreparationChange>,
    /// The accepted starting snapshot for each target, before its build.
    starting_snapshots: BTreeMap<String, String>,
    /// The same right after the last step that ran for another target and that this one needs too.
    /// A build that they share starts there.
    past_steps: BTreeMap<String, String>,
    /// The stamp of each folder of a declared read at the later of the two, by target, so a target
    /// whose folders alone moved names them.
    start_folders: BTreeMap<String, BTreeMap<String, String>>,
    /// What the run found of the ignored files right after the steps of each target.
    after_steps: BTreeMap<String, IgnoredLook>,
    /// The last look at each target that waits for its turn while a step it needs runs for
    /// another one.
    seen: BTreeMap<String, waiting::Seen>,
    /// The build folders in the checkout that each target's last look found missing.
    unbuilt: BTreeMap<String, Vec<build_folders::Unbuilt>>,
    /// Where the tools of each target write in the checkout, as its last look found.
    builds: BTreeMap<String, built_beside::Builds>,
    /// Whether this process may still make them. A worker never may, because its coordinator did.
    /// No run may once a command of it ran, because the targets before may read beside them.
    makes_build_folders: bool,
    /// When the run took the starting snapshots of its cacheable targets, as Unix `(secs, nanos)`,
    /// or `None` when it took none. A file that changed later is named when a shared build is
    /// older than it.
    run_started: Option<(i64, i64)>,
    /// Targets that used another target's build after their own inputs or compiler changed from
    /// the starting snapshot.
    stale_shared_build: Vec<(String, StaleSharedBuild)>,
    /// Each looked-up target's digest of the key parts that no file holds, which its test
    /// programs' own keys hold.
    settled: BTreeMap<String, String>,
    graph: graph::Graph<'a>,
    /// Whether the run is a read audit, which answers from no pass and stores or keeps nothing.
    audit: bool,
    always: Always,
    /// A read audit watches every leaf, including those refused before a snapshot.
    /// These watches have no key, no pass and no place in normal settlement.
    unkeyed: BTreeMap<String, boundary::Watch>,
    /// What a read audit sees of the steps of its target.
    stepped: boundary::Steps,
    /// The project's reads table: `None` when it has none, an error when it could not be read, in
    /// which case each target counts the whole checkout as it would without one.
    reads: Result<Option<fastgate_reuse::table::Table>, Vec<Diagnostic>>,
    /// Pre-run `before`-snapshot bundle handed off by the coordinator for this worker's initial
    /// lookup.
    handoff: Option<BeforeHandoff>,
    tells_tools: Option<TellsTools<'a>>,
    #[cfg(test)]
    snapshot_threads: Option<usize>,
}

/// Filesystem identities of the checkout root and its Git directories at run start, so swapping
/// a different checkout into the same path is detected even when config text and paths match.
#[derive(Clone, Copy, PartialEq, Eq)]
struct CheckoutIdentity {
    root: fastgate_base::fs::file::FileId,
    dot_git: fastgate_base::fs::file::FileId,
    common_git: fastgate_base::fs::file::FileId,
}

impl CheckoutIdentity {
    fn of(root: &Path, top: &Path, common_git_dir: &Path) -> Option<Self> {
        use fastgate_base::fs::file::{id_at, id_following};
        Some(Self {
            root: id_following(root).ok()?,
            dot_git: id_at(&top.join(".git")).ok()?,
            common_git: id_following(common_git_dir).ok()?,
        })
    }
}

/// What moved while the run was going for a target that used another target's build.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SharedChange {
    Files,
    /// Only the stamps of folders it reads moved: a name was made or removed in one, such as a
    /// build folder, while every file it reads stayed the same.
    Folders,
    Compiler,
    Both,
}

impl SharedChange {
    pub fn merge(self, other: Self) -> Self {
        use SharedChange::*;
        match (self, other) {
            (one, two) if one == two => one,
            (Files | Folders, Files | Folders) => Files,
            _ => Both,
        }
    }
}

/// Details of a target that used another target's build after its starting inputs or compiler
/// moved: what changed, plus up to three stamped files newer than the run's start.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StaleSharedBuild {
    pub change: SharedChange,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// Why `files` is empty though files changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unnamed: Option<String>,
}

pub type Notes = BTreeMap<String, VerdictNote>;

/// What a run's verdict decisions left: each considered target's note, any targets that used
/// another target's build after their own inputs or compiler changed, and in shadow mode every
/// target's shadow record.
#[derive(Default)]
pub struct Finished {
    pub deferred: Option<DeferredPass>,
    /// What the run tells a person about a stored pass that a fresh run did not repeat, or one
    /// that each run keeps from being stored.
    pub wrong: Vec<Diagnostic>,
    pub notes: Notes,
    /// The targets whose fresh pass the run stored.
    pub stored: BTreeSet<String>,
    pub shadow: BTreeMap<String, Shadow>,
    pub stale_shared_build: Vec<(String, StaleSharedBuild)>,
    /// What a read audit found for each target it watched.
    pub audits: Vec<Audit>,
}

/// What the store said of a target, and the keys that its run stores and marks. The worker that
/// runs the target gets it whole or not at all, because a decision about reuse must not rest on
/// half of it. So no field has a default, and an `Option` that is missing is an error too.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Choice {
    missed: bool,
    /// Whether the store held a pass that matches, which a start of the target then ends.
    matched: bool,
    /// The key of what the run makes, under which a green end stores its pass.
    key: VerdictKey,
    /// The key of the same target built with its group, when the build folder decides which of the
    /// two the run makes.
    #[serde(deserialize_with = "Option::deserialize")]
    grouped: Option<VerdictKey>,
    builds: Builds,
    /// The key that a failure is remembered under.
    failed: VerdictKey,
    /// What [`Results::taken_back`] said at the look.
    #[serde(deserialize_with = "Option::deserialize")]
    taken_back: Option<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    sampled: Option<VerdictPass>,
}

struct Pending {
    choice: Choice,
    /// The watch on the ignored files the key leaves out, while the target runs.
    watch: boundary::Watch,
    /// Stamps of ignored files a test opened, checked beside the compiler's own extra inputs.
    observed: Vec<InputStamp>,
    /// The files that a test opened in this run or for an earlier pass.
    learned: boundary::Recorded,
    /// Whether the target did not pass and opened a file beside its key, or may have. Only a pass
    /// is worth reading such a file for.
    unread: bool,
    attempt: Attempt,
    before: Snapshot,
    /// Where the target itself starts, when its steps ran after `before`.
    start: Start,
    /// When the target's own command started.
    started: writer::Started,
    environment: Vec<(OsString, OsString)>,
    /// The environment the target runs with, which a language's own tools run in too.
    launched: BTreeMap<String, String>,
}

impl<'a> Run<'a> {
    pub fn new(run: Scope<'a>, reload: Reload<'a>) -> Option<Self> {
        Self::open(run, reload, false)
    }

    fn open(run: Scope<'a>, reload: Reload<'a>, selecting: bool) -> Option<Self> {
        let repo = run.repo;
        let (store, keys) = if selecting {
            (
                Results::open_read_only(run.home, run.project).ok()?,
                run.home.existing_case_keys().ok()??,
            )
        } else {
            (
                Results::open_verdict(run.home, run.project).ok()?,
                run.home.case_keys().ok()?,
            )
        };
        let place = Place {
            compiled: &run.loaded.compiled,
            folder: store.folder().to_owned(),
            exclude: run
                .loaded
                .project
                .fastignore
                .prefixed(std::path::Path::new(&repo.prefix)),
            hints: store.hints(&run.loaded.root),
            repo,
        };
        let blocks = crate::recipes::Blocks::over(run.loaded, (&store, run.home), run.languages);
        let common_git_dir = place.repo.common_dir().ok()?;
        let checkout_id = CheckoutIdentity::of(&run.loaded.root, &place.repo.top, &common_git_dir)?;
        Some(Self {
            loaded: run.loaded,
            scoped: run.scoped,
            filters: run.filters,
            languages: run.languages,
            answers: {
                let mut answers = tools::Answers::new(keys);
                answers.with_root(run.loaded.root.clone());
                answers.take_turns_in(&run.home.path(Area::Tools));
                answers
            },
            resources: resources::Batch::new(run.loaded, run.home.root()),
            recipes: recipes::Batch::new(blocks),
            selecting,
            redactor: std::sync::OnceLock::new(),
            step_environments: Default::default(),
            sources: reach::Sources::new(&run.loaded.root, &run.loaded.project.cache),
            reload,
            run_id: run.run_id,
            invocation: run.run_id,
            dir: run.dir,
            configs: run
                .loaded
                .keyed_configs()
                .filter(|p| run.loaded.project.resource.is_empty() || !run.loaded.resource_file(p))
                .cloned()
                .collect(),
            store,
            common_git_dir,
            worktrees: std::sync::OnceLock::new(),
            checkout_id,
            place: Arc::new(place),
            files: None,
            read: BTreeSet::new(),
            above: BTreeMap::new(),
            looked: BTreeSet::new(),
            leaves: Vec::new(),
            checked: BTreeMap::new(),
            coverage: BTreeMap::new(),
            stored: BTreeSet::new(),
            pending: BTreeMap::new(),
            decisions: BTreeMap::new(),
            shadow: run.shadow.then(shadow::Ledger::default),
            checks: Checks::One(decide::first_rate()),
            confirms: false,
            wrong: Vec::new(),
            contracts: boundary::Contracts::default(),
            drawn: BTreeSet::new(),
            revisions: None,
            keyless: unsettled::Unsettled::new(),
            preparation: BTreeMap::new(),
            starting_snapshots: BTreeMap::new(),
            past_steps: BTreeMap::new(),
            start_folders: BTreeMap::new(),
            after_steps: BTreeMap::new(),
            seen: BTreeMap::new(),
            unbuilt: BTreeMap::new(),
            builds: BTreeMap::new(),
            makes_build_folders: true,
            run_started: None,
            stale_shared_build: Vec::new(),
            settled: BTreeMap::new(),
            graph: graph::Graph::new(run.home, run.project),
            audit: false,
            always: Always::Runs,
            unkeyed: BTreeMap::new(),
            stepped: boundary::Steps::default(),
            reads: fastgate_reuse::table::Table::load(&run.loaded.root),
            handoff: None,
            tells_tools: None,
            #[cfg(test)]
            snapshot_threads: None,
        })
    }

    fn snapshot_width(&self) -> usize {
        #[cfg(test)]
        let limit = self.snapshot_threads;
        #[cfg(not(test))]
        let limit = None;
        decide::snapshot_width(limit)
    }

    /// Gives the worker the digest of the coordinator's starting snapshot of `target` (and when
    /// the run began), so it can check whether inputs moved before storing a pass that used
    /// another target's build.
    pub fn set_coordinator_snapshot(
        &mut self,
        target: impl Into<String>,
        digest: Option<String>,
        started_at: Option<(i64, i64)>,
    ) {
        self.makes_build_folders = false;
        // Even a part excluded from pass lookup can have a shared recipe
        // whose post-step snapshot the worker must verify.
        let target = target.into();
        if let Some(digest) = digest {
            self.starting_snapshots.insert(target, digest);
        }
        self.run_started = started_at;
    }

    /// The passes of the project, as this run decides about them.
    fn passes(&self) -> Passes<'_> {
        self.store.passes(&self.loaded.root, self.invocation)
    }

    /// Runs every matching pass fresh to verify it, for a target whose coordinator already drew
    /// the verification sample.
    pub fn sample_every_match(&mut self) {
        self.checks = Checks::Every;
    }

    /// Names the run that this worker does a part of, so that its workers know each other's red ends.
    pub fn part_of(&mut self, invocation: &'a str) {
        self.invocation = invocation;
    }

    /// A parallel worker sees one parent, but the store has only one pass per part. So a part that
    /// other parents of the `selection` run after other steps is keyed for none of them.
    pub fn check_part_owners(&mut self, part: &str, selection: &[String]) {
        let config = &self.loaded.config;
        let leaves = |parent| config.graph.leaves(parent).unwrap_or_default();
        let leaves = selection.iter().flat_map(|parent| leaves(parent));
        let mut above = leaves
            .filter(|leaf| leaf.id.run_name() == part)
            .map(|leaf| match &leaf.id {
                JobId::Part { parent, .. } => &config.runs[parent].needs[..],
                JobId::Target(_) => &[],
            });
        let first = above.next();
        if above.any(|other| Some(other) != first) {
            self.looked.insert(part.to_owned());
            self.refuse(
                part,
                "the selected targets run this part after different recipes",
            );
        }
    }

    /// `tell` gets what the run waits for, when it starts a tool that may install itself for longer
    /// than a second.
    pub fn tells_tools(&mut self, tell: TellsTools<'a>) {
        self.tells_tools = Some(tell);
    }

    /// Installs pre-run `cargo metadata` answers captured by this run's coordinator.
    pub fn with_shared_metadata(&mut self, metadata: SharedMetadata) {
        self.answers.install_shared(metadata);
    }

    /// Records the `cargo metadata` answers this run asks before its commands, to hand to its
    /// workers. Only a coordinator that hands answers to its workers asks for this, because
    /// recording parses each whole answer and reads every manifest that it names.
    pub fn record_shared_metadata(&mut self) {
        self.answers.record_shared();
    }

    /// Returns the verified pre-run `cargo metadata` answers captured in this run, to hand to
    /// workers. It is empty unless [`Self::record_shared_metadata`] asked for them.
    pub fn shared_metadata(&self) -> SharedMetadata {
        self.answers.export_shared()
    }

    /// Drops what the run decided for `target`, so whatever runs it decides again.
    pub fn forget(&mut self, target: &str) {
        self.decisions.remove(target);
        self.pending.remove(target);
    }

    /// Keeps the note of each target this run reused and returns those notes, dropping every other
    /// decision. A coordinator ends its decisions this way: each target it did not reuse goes to
    /// a worker, which decides that target again and keeps its own note.
    pub fn keep_reused(mut self) -> Notes {
        self.graph_compare_reused();
        let decisions = std::mem::take(&mut self.decisions);
        let reused = decisions
            .into_iter()
            .filter(|(_, (_, note))| note.state == VerdictState::Reused);
        self.keep_notes(reused)
    }

    fn visible_ignored(&self, path: &Path) -> Option<String> {
        self.redactor().visible_ignored(path)
    }

    fn redactor(&self) -> &crate::process::redact::Redactor {
        self.redactor
            .get_or_init(|| run_redactor(&self.loaded.config, None))
    }

    /// Keeps each decision's note with the store, its reason masked as the run's output is.
    fn keep_notes(
        &self,
        decisions: impl IntoIterator<Item = (String, (Option<VerdictKey>, VerdictNote))>,
    ) -> Notes {
        let redactor = self.redactor();
        decisions
            .into_iter()
            .map(|(name, (key, mut note))| {
                note.why = redactor.apply(&note.why);
                for line in &mut note.programs {
                    *line = redactor.apply(line);
                }
                for text in note.graph.iter_mut().flat_map(|graph| graph.texts()) {
                    *text = redactor.apply(text);
                }
                for told in [&mut note.told.kept, &mut note.told.graph] {
                    if let Some(Err(why)) = told {
                        *why = redactor.apply(why);
                    }
                }
                note.compared_with = note.compared_with.map(|at| redactor.apply(&at));
                note.preparation = self.preparation.get(&name).cloned();
                if let Some(changes) = &mut note.changed_ignored {
                    changes.redact(|name| redactor.protects(name));
                }
                let _ = self
                    .store
                    .keep_verdict_note(&self.loaded.root, &name, key, note.clone());
                (name, note)
            })
            .collect()
    }

    /// Whether the config files and the project's place in its repository are still those the run
    /// started from. The checkout is opened again here on purpose: the run's own open is older
    /// than the decision, and this open is what sees a checkout that moved since.
    fn config_matches(&self) -> bool {
        (self.reload)().is_some_and(|options| {
            config_unchanged(self.loaded, &options)
                && Repo::open(&self.loaded.root).is_ok_and(|repo| {
                    repo.prefix == self.place.repo.prefix
                        && repo.common_dir().is_ok_and(|dir| {
                            dir == self.common_git_dir
                                && CheckoutIdentity::of(&self.loaded.root, &repo.top, &dir)
                                    == Some(self.checkout_id)
                        })
                })
        })
    }

    fn explain_ignored_miss(&mut self, name: &str, pending: &Pending) {
        // The starter and coordinator discard misses. Only the run that
        // retains this decision compares the original snapshot, before publication.
        if pending.choice.missed
            && let Some((_, note)) = self.decisions.get_mut(name)
        {
            note.changed_ignored = pending.before.ignored().and_then(|ignored| {
                let (key, last) = (&pending.choice.key, note.ignored_pass.as_ref());
                self.store
                    .ignored_changes(&self.loaded.root, name, key, ignored, last)
            });
        }
    }

    /// Stores the passes the run proved. `cap` says whether the run's unit kept clear of its hard
    /// memory cap, read once every target here has ended: an `Err` gives why no pass is stored,
    /// because an allocation the cap refused can end in a passing exit.
    pub fn finish(mut self, report: &Report, cap: Result<(), String>) -> Finished {
        if self.audit {
            return self.finish_audit(report);
        }
        // A file that changes from here on may not hold what a pass counted.
        let since = fastgate_base::fs::file::stamped_now();
        let retired = fastgate_diag::exit_code(&report.diagnostics) == 0;
        let refused: Option<Cow<'static, str>> = if retired {
            cap.err().map(Cow::Owned)
        } else {
            Some(Cow::Borrowed("the run did not retire cleanly"))
        };
        let leaves = std::mem::take(&mut self.leaves);
        // A unit ends more than once as a part of two targets. Red once in a run is red, so a red
        // end takes the unit's look, and no green one beside it stores a pass.
        let mut ended_targets: Vec<&TargetReport> = leaves.iter().chain(&report.targets).collect();
        ended_targets.sort_by_key(|end| !ended_red(end));
        // The tools answered before the commands ran. Asking again after them is what lets a
        // compiler that changed during the run refuse the store. An answer that the look at the
        // checkout and the answers asked again still settle is kept.
        self.answers.run_ended(self.store.agreed(&self.loaded.root));
        let mut jobs: Vec<(usize, Pending)> = Vec::new();
        let mut skipped: BTreeMap<usize, Withheld> = BTreeMap::new();
        for (index, target) in ended_targets.iter().enumerate() {
            let Some(mut pending) = self.pending.remove(&target.name) else {
                continue;
            };
            self.explain_ignored_miss(&target.name, &pending);
            if target.reused.is_none()
                && target.status != TargetStatus::NotRun
                && let Some(cause) = pending.before.warning.as_deref()
                && self.store.claim_input_warning(&self.place.repo.top)
            {
                self.wrong.push(Diagnostic::warning(
                    &fastgate_diag::codes::select::TEST_INPUTS_UNKNOWN,
                    self.redactor().apply(cause),
                ));
            }
            let held = self.withheld(target, &mut pending);
            // A run that changed files is looked at again, because the look says what else it wrote.
            let look = held.as_ref().is_none_or(|held| !held.changed.is_empty());
            // A red end counts for the files as they are now, whatever else went wrong.
            if look && (refused.is_none() || ended_red(target)) {
                jobs.push((index, pending));
            }
            let held = held.or_else(|| refused.as_deref().map(Withheld::new));
            skipped.extend(held.map(|held| (index, held)));
        }
        let ended = self.ended(jobs.iter().map(|(_, pending)| &pending.before.files));
        let looked = || jobs.iter().map(|(i, _)| ended_targets[*i].name.as_str());
        self.observe_resources(looked());
        self.observe_recipes(looked());
        let reader = self.reader();
        let afters = decide::run_parallel(&jobs, self.snapshot_width(), |(index, pending)| {
            let name = &ended_targets[*index].name;
            let _snap = fastgate_base::trace::target_span("cache_store_snapshot", name);
            let mut moments = ended.iter();
            let moment = moments.find(|(files, _)| Arc::ptr_eq(files, &pending.before.files));
            let (_, listing) = moment.expect("each look has its moment after");
            let listing = listing.as_ref().map_err(Clone::clone)?;
            let mut after =
                reader.snapshot(name, &pending.environment, &pending.launched, listing, None)?;
            after.unsaid.clone_from(&pending.before.unsaid);
            Ok(after)
        });
        let mut ready: BTreeMap<usize, (Pending, Result<Snapshot, Unkeyable>)> = jobs
            .into_iter()
            .zip(afters)
            .map(|((index, pending), after)| (index, (pending, after)))
            .collect();
        if let Some(agreed) = self.answers.agreed() {
            self.store.keep_agreed(&self.loaded.root, agreed);
        }
        let stood_still = self.mark_red_ends(
            ready
                .iter()
                .map(|(index, end)| (ended_targets[*index], end)),
        );
        self.graph_ended(&ended_targets, stood_still);
        // One config check after every after-snapshot covers each target's run.
        let config = !ready.is_empty() && self.config_matches();
        for (index, target) in ended_targets.iter().enumerate() {
            let publication = if let Some(held) = skipped.remove(&index) {
                let why = self.hold_back(&target.name, held, ready.remove(&index));
                Some(Ok(Cow::Owned(why)))
            } else {
                ready.remove(&index).map(|(pending, after)| {
                    after
                        .and_then(|after| {
                            if config {
                                self.publish(target, pending, (after, since))
                            } else {
                                Ok("config changed during the run")
                            }
                        })
                        .map(Cow::Borrowed)
                })
            };
            let (loaded, filters) = (self.loaded, &self.filters);
            let (_, note) = self
                .decisions
                .entry(target.name.clone())
                .or_insert_with(|| (None, unpermitted_reason_for(loaded, filters, &target.name)));
            if target.rested() > 0 {
                note.why.push_str(&format!(
                    ". {} of its packages that can start programs rested, because the change holds only \
                     source that they are not built from",
                    target.rested()
                ));
            }
            let said =
                publication.map(|result| result.map_or_else(|why| why.0, |said| said.into_owned()));
            if let Some(said) = &said {
                note.why.push_str(". ");
                note.why.push_str(said);
            } else if note.state == VerdictState::Reused && target.reused.is_none() {
                *note = fresh("the run could not retain the reuse evidence");
            }
            if target.reused.is_none() {
                let why = said
                    .as_deref()
                    .unwrap_or("the run had no look at it to end");
                self.graph_lacks(&target.name, why);
            }
            self.tell_kept(target, said);
        }
        let reused = ended_targets
            .iter()
            .filter(|target| target.reused.is_some());
        let kept = reused.map(|target| &target.name).chain(&self.stored);
        self.wrong.extend(ctest_warning(self.loaded, kept));
        self.graph_finish();
        let redactor = self.redactor();
        let shadow = self.shadow.as_ref().map_or_else(BTreeMap::new, |ledger| {
            report
                .targets
                .iter()
                .map(|target| {
                    let why = self.decisions.get(&target.name).map_or_else(
                        || "the target is not eligible for reuse".to_owned(),
                        |(_, note)| redactor.apply(&note.why),
                    );
                    let run = self.loaded.config.runs.get(&target.name);
                    let record = ledger.record(&self.store, &self.loaded.root, target, run, why);
                    (target.name.clone(), record)
                })
                .collect()
        });
        let decisions = std::mem::take(&mut self.decisions);
        let stale_shared_build = std::mem::take(&mut self.stale_shared_build);
        let notes = {
            let _write = fastgate_base::trace::span("cache_store_write");
            self.keep_notes(decisions)
        };
        Finished {
            deferred: self.resources.deferred.take(),
            wrong: std::mem::take(&mut self.wrong),
            notes,
            stored: std::mem::take(&mut self.stored),
            shadow,
            stale_shared_build,
            audits: Vec::new(),
        }
    }

    /// What the checkout is now that every command has ended, once for each look in `before`. A
    /// serial run may have looked again before each of its targets.
    fn ended<'f>(
        &self,
        before: impl Iterator<Item = &'f Arc<Files>>,
    ) -> Vec<(Arc<Files>, Result<Listing<'a>, Unkeyable>)> {
        let mut ended: Vec<(Arc<Files>, _)> = Vec::new();
        for files in before {
            if !ended.iter().any(|(known, _)| Arc::ptr_eq(known, files)) {
                let now = Listing::after(Arc::clone(&self.place), files, snapshot::until());
                ended.push((Arc::clone(files), now));
            }
        }
        ended
    }

    fn record_ignored(&mut self, name: &str, key: &VerdictKey, snapshot: &Snapshot) {
        let Some((_, note)) = self.decisions.get_mut(name) else {
            return;
        };
        let Some(ignored) = snapshot.ignored() else {
            return;
        };
        if self.store.bind_ignored(note, key, ignored, self.run_id) {
            let redactor = self
                .redactor
                .get_or_init(|| run_redactor(&self.loaded.config, None));
            self.store
                .keep_ignored(&self.loaded.root, name, note, ignored, |path| {
                    redactor.protects(path)
                });
        }
    }

    fn publish(
        &mut self,
        target: &TargetReport,
        mut pending: Pending,
        (after, since): (Snapshot, (i64, i64)),
    ) -> Result<&'static str, Unkeyable> {
        if proof::built_other_than_keyed(
            self.loaded.config.runs.get(&target.name),
            target.build_mode,
        ) {
            return Ok(
                "the target built alone after its group's build failed, so its pass is not stored",
            );
        }
        // A tool can supply its own verified results alongside fresh ones.
        // A target that omitted work altogether is checked separately below.
        let pass = self.proved_pass(target);
        let mut outputs = fastgate_cache::declared::Outputs::default();
        let unchanged =
            pending
                .before
                .verify_unchanged(&after, Some(&mut outputs), self.redactor(), &|path| {
                    cargo_advice::program(
                        self.loaded,
                        &self.place.repo,
                        self.redactor(),
                        path,
                        false,
                    )
                });
        let unchanged = unchanged.and_then(|()| {
            let visible = |path: &Path| self.visible_ignored(path);
            let start = pending.start.of(&pending.before);
            start
                .inputs()
                .verify_outputs_kept(after.inputs(), &mut outputs, &visible)
        });
        let unchanged = unchanged
            .map_err(|why| self.offer_rewrites(why, (&target.name, pending.started), &outputs));
        if target.status == TargetStatus::Passed && target.rested() > 0 {
            return Ok("so no pass of the whole target is stored or checked");
        }
        // A reused pass says that each entry's case exists and was left out, so one that found no
        // case makes none.
        if target.status == TargetStatus::Passed && self.missed_a_skip(target) {
            return Ok("an entry of the skip list matches no case, so its pass is not stored");
        }
        let proved = pass.as_ref().map(|proved| &proved.pass);
        // A red check deletes the pass although the run moved a file, because the files as they
        // were still have the key of that pass.
        if (unchanged.is_ok() || target.status == TargetStatus::Failed)
            && let Some(why) = self.check(target, &pending, (proved, unchanged.is_ok()))
        {
            return Ok(why);
        }
        if unchanged.is_err()
            && pass.is_some()
            && let Some(change) = outputs.warning.take()
        {
            let run = (target.name.as_str(), pending.started);
            self.tell_what_it_writes(run, change, &outputs.changed_in);
        }
        unchanged?;
        if let Some(path) = self.read_beside(&target.name, &pending.before) {
            return Err(Unkeyable::new(format!(
                "the tool read `{path}`, which the pass key does not hold, so its pass is not stored"
            )));
        }
        if let Some(why) = self.moves_each_run(&target.name, &pending.before) {
            return Err(why);
        }
        if let Some(shared) = &target.shared_build
            && let Some((why, change)) =
                proof::shared_build_check(shared, &pending.before, self.build_start(&target.name))
        {
            if let Some(change) = change {
                let (files, unnamed) = match change {
                    SharedChange::Compiler => (Vec::new(), None),
                    SharedChange::Folders => self.moved_folders(&target.name, &pending.before),
                    SharedChange::Files | SharedChange::Both => {
                        self.changed_files_since(&pending.before)
                    }
                };
                let stale = StaleSharedBuild {
                    change,
                    files,
                    unnamed,
                };
                self.stale_shared_build.push((target.name.clone(), stale));
            }
            return Ok(why);
        }
        let extras = match &target.compiled_inputs {
            Some(compiled) => compiled::extra_compiled_stamps(
                compiled,
                &self.loaded.root,
                after.inputs(),
                (
                    &self.loaded.config.runs[&target.name].env,
                    &pending.launched,
                ),
            )
            .map(Some)
            .map_err(Unkeyable::new)?,
            None => None,
        };
        let some_cases = self.filters.on(&target.name).is_some();
        self.list_read((&target.name, some_cases), &pending.before, extras.as_ref());
        self.tell_evidence(target, &pending, (extras.as_ref(), pass.is_some()));
        let key = match (&pending.choice.grouped, target.build_mode) {
            (Some(grouped), Some("group")) => grouped,
            _ => &pending.choice.key,
        };
        let failed = &pending.choice.failed;
        let keys = PassKeys { pass: key, failed };
        let may = || self.passes().may_store(&pending.attempt, keys).err();
        let refused = pass.as_ref().and_then(|_| may());
        let borrows = self.borrows(&target.name);
        let created = match pass.is_none() || borrows {
            true => None,
            false => self.created_key((target, &pending), (outputs.created, &after)),
        };
        match refused {
            Some(NotStored::RedHere) => self.graph_lacks(&target.name, NotStored::RedHere.why()),
            _ => {
                let created = created.as_ref().map(|created| (created, &after));
                self.graph_rows(
                    target,
                    (&pending, created),
                    (extras.as_ref(), pass.as_ref()),
                );
            }
        }
        if let Some(refused) = refused {
            return Ok(refused.why());
        }
        if let Some(Proved {
            mut pass,
            report,
            names,
        }) = pass
        {
            let _write = fastgate_base::trace::target_span("cache_store_write", &target.name);
            let learned = std::mem::take(&mut pending.learned);
            let mut artifacts: Vec<InputStamp> = report.into_iter().collect();
            artifacts.extend(extras.into_iter().flat_map(|extras| extras.stamps));
            artifacts.extend(std::mem::take(&mut pending.observed));
            self.complete(target, &mut pass, names);
            let before = (key, &pending.before);
            let (named, at) = created
                .as_ref()
                .map_or(before, |created| (&created.pass, &after));
            let ignored = at.ignored();
            let named = ignored.and_then(|ignored| Baseline::of(named, ignored, &pass.origin));
            let of = (target.name.as_str(), &after);
            let record =
                (!some_cases).then(|| self.record(of, (&artifacts, learned.opened), since, named));
            if borrows {
                self.defer(&pending, key, pass, (artifacts, record));
                return Ok("pass awaits shared resource retirement");
            }
            let store = |keys: PassKeys<'_>, pass, artifacts| {
                let passes = self.passes();
                passes.store(&pending.attempt, keys, pass, artifacts)
            };
            let publish = || {
                // A pass lost here costs the next run its reuse and never an answer.
                let created = created.filter(|created| {
                    let own = created.pass.selector == key.selector;
                    own || store(created.keys(), pass.clone(), artifacts.clone()).is_ok()
                });
                store(keys, pass, artifacts).is_ok().then_some(created)
            };
            let kept = self.keep_counted(&target.name, record.as_ref(), publish);
            let Ok(kept) = kept else {
                return Ok("what the pass counts could not be recorded, so it was not stored");
            };
            let Some(reused) = kept else {
                return Ok("the pass could not be stored");
            };
            if !some_cases {
                let (key, at) = match &reused {
                    Some(created) => (&created.pass, &after),
                    None => (key, &pending.before),
                };
                self.record_ignored(&target.name, key, at);
            }
            if reused.is_none() {
                self.tell_what_it_left(&target.name, &outputs);
            }
            self.stored.insert(target.name.clone());
            return Ok(match self.scoped.contains_key(&target.name) {
                _ if some_cases => "a verified pass of the chosen cases alone was stored",
                true => "a verified pass of that part alone was stored",
                false => "a verified pass was stored",
            });
        }
        Ok(match target.untested.is_empty() {
            true => "the report did not prove a complete zero-retry pass",
            false => "no test reaches the change, so there is no pass to store",
        })
    }

    /// The `writes` line that declares `files`, relative to the checkout's top, with `more`
    /// past them, for those in the project's folder, where the line's paths begin. What Git lists
    /// in the project is asked only when a folder is to be judged, and from the listing the
    /// process kept when there is one. A listing that cannot be had folds nothing.
    fn rewrites_line<'f>(
        &self,
        files: impl IntoIterator<Item = &'f Path>,
        more: usize,
    ) -> Option<rewrites::Rewrites> {
        let repo = &self.place.repo;
        let listed = || repo.first_candidates().ok();
        rewrites::rewrites(Path::new(&repo.prefix), files, more, listed)
    }

    /// `why` no pass of `target` is stored, with the `writes` line that settles it when the
    /// files it names were put back.
    fn offer_rewrites(
        &self,
        why: Unkeyable,
        (target, started): (&str, writer::Started),
        outputs: &fastgate_cache::declared::Outputs,
    ) -> Unkeyable {
        let back = &outputs.put_back;
        let files = back.files.iter().map(PathBuf::as_path);
        let writer = self.writer((target, started), files.clone());
        let why_ends = why.0.trim_end_matches('.');
        if let Writer::Steps(advice) = &writer
            && !back.files.is_empty()
        {
            return Unkeyable::new(format!("{why_ends}. {advice}"));
        }
        let Some(offer) = self.rewrites_line(files, back.more) else {
            return why;
        };
        let it = if back.files.len() + back.more == 1 {
            "it"
        } else {
            "them"
        };
        let spot = self.loaded.spot(target);
        let mut text = format!(
            "{why_ends}. If `{target}` writes {it}, commit these lines in {}:\n{}\nOnly add this \
             if this target is the only writer of the file during its run",
            spot.file.display(),
            spot.lines("writes", &offer.list),
        );
        if let Some(note) = offer.note {
            text.push_str(&format!(". {note}"));
        }
        if let Writer::Unknown(advice) = writer {
            text.push_str(&format!(". {advice}"));
        }
        Unkeyable::new(text)
    }

    fn tell_what_it_writes(
        &mut self,
        (target, started): (&str, writer::Started),
        change: fastgate_cache::declared::IgnoredChange,
        changed_in: &BTreeSet<PathBuf>,
    ) {
        use fastgate_cache::declared::IgnoredChange;
        let message = match change {
            IgnoredChange::Named { path, hint } => {
                let mut text = format!(
                    "`{path}` changed while `{target}` ran, and Git ignores it, so the pass is not \
                     kept and the next run starts `{target}` again."
                );
                if let Some(hint) = hint {
                    text.push(' ');
                    text.push_str(&hint);
                }
                let others = left::other_folders(&path, changed_in, self.redactor());
                if !others.is_empty() {
                    text.push_str(&format!(" The same holds for what changed in {others}."));
                }
                let writer = self.writer((target, started), [Path::new(&path)]);
                if let Writer::Steps(advice) = writer {
                    text.push_str(&format!(" {advice}."));
                }
                text
            }
            IgnoredChange::Protected => format!(
                "1 protected ignored file changed while `{target}` ran. The pass was not stored."
            ),
            IgnoredChange::Removed => {
                format!("1 ignored file was removed while `{target}` ran. The pass was not stored.")
            }
        };
        self.wrong.push(Diagnostic::warning(
            &fastgate_diag::codes::run::RUN_WRITES_INPUT,
            self.redactor().apply(&message),
        ));
    }

    /// Says which counted ignored files a run that stored its pass left behind, when its pass does
    /// not stand under the key of the files as the run left them, because the next run counts
    /// them and starts `target` again.
    fn tell_what_it_left(&mut self, target: &str, outputs: &fastgate_cache::declared::Outputs) {
        let (appeared, written) = (&outputs.appeared, &outputs.appeared_written);
        let Some(text) = left::left_behind(
            target,
            appeared,
            &self.place.exclude,
            written,
            self.redactor(),
        ) else {
            return;
        };
        let shown = self.redactor().apply(&text);
        self.wrong.push(Diagnostic::warning(
            &fastgate_diag::codes::run::RUN_LEAVES_INPUT,
            shown,
        ));
    }

    /// The folders of declared reads whose stamp differs between the starting snapshot of
    /// `target` and `before`, which only a name made or removed in them moves.
    fn moved_folders(&self, target: &str, before: &Snapshot) -> (Vec<String>, Option<String>) {
        let Some(start) = self.start_folders.get(target) else {
            let why = "the starting snapshot sent no folder stamps";
            return (Vec::new(), Some(why.into()));
        };
        let now = before.inputs().folder_stamp_rows();
        let named: BTreeSet<&String> = start.keys().chain(now.keys()).collect();
        let moved = named
            .into_iter()
            .filter(|folder| start.get(*folder) != now.get(*folder))
            .map(PathBuf::from)
            .collect();
        // A read at the top of the checkout stamps the top itself, whose name is empty.
        shown_changes(moved, |path| match path.as_os_str().is_empty() {
            true => Some(".".to_owned()),
            false => self.visible_ignored(path),
        })
    }

    /// Notes the starting snapshot `before` of `target`: its key, which goes in `snapshots`, and
    /// the first stamps of its folders, which stay until the build folders are made.
    fn note_start(
        &mut self,
        target: &str,
        before: &Snapshot,
        snapshots: &mut BTreeMap<String, String>,
    ) {
        snapshots.insert(target.to_owned(), before.key().to_owned());
        let rows = || before.inputs().folder_stamp_rows();
        self.start_folders
            .entry(target.to_owned())
            .or_insert_with(rows);
    }

    /// Takes the folder stamps of the starting snapshots this run took, by target, for the
    /// workers that check them.
    pub fn take_start_folders(&mut self) -> BTreeMap<String, BTreeMap<String, String>> {
        std::mem::take(&mut self.start_folders)
    }

    /// Gives a worker the coordinator's folder stamps of `target`, which [`Self::moved_folders`]
    /// compares with its own.
    pub fn set_coordinator_folders(&mut self, target: &str, rows: BTreeMap<String, String>) {
        self.start_folders.insert(target.to_owned(), rows);
    }

    /// Up to three paths of the key written after the run started, the ignored ones included,
    /// or why none is named.
    fn changed_files_since(&self, before: &Snapshot) -> (Vec<String>, Option<String>) {
        let Some(boundary) = self.run_started else {
            let why = "the worker was not told when the run started";
            return (Vec::new(), Some(why.into()));
        };
        let inputs = before.inputs();
        let mut candidates = inputs.changed_since(boundary, usize::MAX);
        // Only a name that may be shown is picked, so a protected one hides no other.
        let shown = |path: &Path| self.visible_ignored(path).is_some();
        candidates.extend(inputs.whole().ignored_since(boundary, shown));
        let root = &self.loaded.root;
        shown_changes(candidates, |path| {
            self.visible_ignored(path.strip_prefix(root).unwrap_or(path))
        })
    }
}

/// Up to three of the changed `candidates` that `shown` may show, picked after the protected ones
/// are left out, or why none is named.
fn shown_changes(
    candidates: Vec<PathBuf>,
    shown: impl Fn(&Path) -> Option<String>,
) -> (Vec<String>, Option<String>) {
    let found = candidates.len();
    let files: Vec<_> = candidates
        .iter()
        .filter_map(|path| shown(path))
        .take(3)
        .collect();
    let unnamed = match (files.is_empty(), found) {
        (false, _) => None,
        (true, 0) => Some("no path of its key written after the run started was identified"),
        (true, _) => Some("the names of the changed paths are protected"),
    };
    (files, unnamed.map(str::to_owned))
}

/// Why a target the run never looked up reuses nothing.
fn unpermitted_reason_for(loaded: &Loaded, filters: &Filters, target: &str) -> VerdictNote {
    match permit::refusal(loaded, target, Always::Runs) {
        Some(reason) => VerdictNote {
            code: reason.code.map(|code| code.id.to_owned()),
            ..fresh(reason.why)
        },
        None => fresh(
            filters
                .refusal(target)
                .unwrap_or("the run did not look for a pass"),
        ),
    }
}

impl Run<'_> {
    /// Whether the config permits reusing a pass of `target` in this run, and one can answer for
    /// the cases that the run keeps to.
    pub(crate) fn permits(&self, target: &str) -> bool {
        permit::refusal(self.loaded, target, self.always).is_none()
            && self.filters.refusal(target).is_none()
    }

    /// Whether the run looks for passes of the cases that `filter` takes, and of all without one.
    pub(crate) fn keeps_to(&self, filter: Option<&crate::contract::Filter>) -> bool {
        self.filters.are_of(filter)
    }

    /// Decides each of `asked`, whose commands a `parts` target runs after the steps `above`. The
    /// run stores one pass by name: the one of the last time it asked about a target, or none when
    /// the steps were others then.
    pub(crate) fn look_up(
        &mut self,
        asked: Vec<(String, BTreeMap<String, String>)>,
        above: &[String],
    ) -> Decided {
        // A worker with a multiply owned part cannot reuse or store its
        // pass. Still verify this parent's preparation against its files.
        if self.revisions.is_some()
            && let [(name, _)] = asked.as_slice()
            && self.looked.contains(name)
        {
            self.above.insert(name.clone(), above.to_vec());
            self.snapshots(&asked);
            return Decided::default();
        }
        let mut once = Vec::new();
        for (target, environment) in asked {
            let first = self.looked.insert(target.clone());
            if first || self.above.get(&target).is_some_and(|was| was == above) {
                // This look is for the end that comes, and a green one before it proves no more.
                self.leaves
                    .retain(|leaf| leaf.name != target || ended_red(leaf));
                self.above.insert(target.clone(), above.to_vec());
                once.push((target, environment));
            } else {
                self.pending.remove(&target);
                self.settled.remove(&target);
            }
        }
        if once.is_empty() {
            return Decided::default();
        }
        let mut decided = self.decide_all(&once);
        self.settle_programs(&once, &decided);
        for (target, _) in &once {
            self.rest_on_steps(target);
        }
        self.make_build_folders(&once, &mut decided);
        decided
    }

    /// The worker's ordinary first lookup also verifies any prepared artifacts
    /// before they can be installed. Never publish a pass across that gap. `false`
    /// when the target may start, and no pass can rest on its steps.
    pub(crate) fn verify_preparation(
        &mut self,
        target: &str,
        now: Option<&String>,
        seal: &preparation::Seal,
    ) -> Result<bool, Unkeyable> {
        let prior = self.starting_snapshots.get(target);
        let now = now.or_else(|| self.worker_revision(target).map(|row| &row.snapshot));
        let same = prior
            .zip(now)
            .is_some_and(|(prior, now)| snapshot::handoff(prior) == snapshot::handoff(now));
        if same && self.confirms(target, seal) {
            return Ok(true);
        }
        // It stores no pass, so nothing rests on what this look could not say.
        if now.is_none() && !seal.blocked() && !self.requires_preparation(target) {
            return Ok(true);
        }
        if self.keyless_before(target, seal) {
            return Ok(false);
        }
        if let Some(beside) = self.moved_unread_alone(target, seal) {
            return Ok(self.rests_beside(target, beside, seal));
        }
        self.forget(target);
        self.settled.remove(target);
        let why = "the shared preparation inputs could not be verified";
        self.refuse(target, why);
        Err(Unkeyable::new(why.into()))
    }

    pub(crate) fn inspected(&self, target: &str) -> bool {
        self.pending.contains_key(target)
    }

    /// Keeps why `target` is not looked up.
    pub(crate) fn refuse(&mut self, target: &str, why: impl Into<String>) {
        self.decisions.insert(target.into(), (None, fresh(why)));
    }

    /// Keeps what a part that ran fresh proved, until the run stores its passes.
    pub(crate) fn part_ended(&mut self, part: &TargetReport) {
        if self.audit || self.pending.contains_key(&part.name) {
            self.leaves.push(part.evidence());
        }
    }

    /// The compiler version report already read when snapshotting `target` before it runs, if any.
    pub(crate) fn compiler_answer(&self, target: &str) -> Option<&str> {
        self.pending
            .get(target)
            .and_then(|pending| pending.before.compiler())
    }

    /// Snapshots every eligible target before a multi-target serial run starts its first target.
    pub(crate) fn prepare_starting_snapshots(
        &mut self,
        asked: &[(String, BTreeMap<String, String>)],
    ) {
        if self.run_started.is_none() {
            self.run_started = unix_now();
        }
        self.starting_snapshots = self.starting_looks(asked);
    }

    /// A target of a serial run or a step before it ended. When it started a program, that may have
    /// changed a tool that the next look names.
    pub(crate) fn commands_ended(&mut self) {
        if self.answers.after_commands() {
            self.makes_build_folders = false;
        }
    }
}

fn unix_now() -> Option<(i64, i64)> {
    fastgate_base::time::unix(SystemTime::now())
}

/// Whether the config these options load now is the one the run loaded. When every file the load
/// consulted still holds the same bytes, nothing is parsed again; otherwise the config is loaded
/// and compared, so an edit that changes nothing still matches.
fn config_unchanged(loaded: &Loaded, options: &LoadOptions) -> bool {
    if *options == loaded.options && loaded.unchanged(Instant::now() + Duration::from_secs(4)) {
        return true;
    }
    #[cfg(test)]
    tests::RELOADS.with(|count| count.set(count.get() + 1));
    fastgate_workspace::config::load(options).is_ok_and(|current| {
        current.root == loaded.root
            && current.missing_rule == loaded.missing_rule
            && current.project == loaded.project
            && (loaded.project.resource.is_empty() || current.layers == loaded.layers)
            && current.consulted_files == loaded.consulted_files
    })
}

fn fresh(why: impl Into<String>) -> VerdictNote {
    VerdictNote {
        why: why.into(),
        ..VerdictNote::default()
    }
}

#[cfg(test)]
mod compiled_tests;
#[cfg(test)]
mod decide_tests;
#[cfg(test)]
mod proof_tests;
#[cfg(test)]
mod settled_tests;
#[cfg(test)]
mod shared_build_tests;
#[cfg(test)]
mod test_path;
#[cfg(test)]
mod tests;
