//! The run's reused verdicts: Rust targets that declare their inputs by default, and targets of every
//! runner when the run or the project asks. No cache fault can replace the runner's judgment.

mod answered;
mod around;
mod compiled;
mod decide;
mod key;
mod permit;
mod proof;
mod self_selecting;
mod shadow;
mod snapshot;
mod tools;

pub use answered::{Answer, Answered};
pub use decide::{Decided, Reused};
pub use permit::every_runner;
pub use shadow::{Agreement, Binary, LastPass, Shadow};
pub use tools::SharedMetadata;

use crate::language::Languages;
use crate::session::{Report, TargetReport, run_redactor};
use fastgate_cache::{
    Unkeyable,
    declared::{Listing, Place},
    files::Files,
    input::InputStamp,
    ordinary::{
        Attempt, ChangedEnvironment, Results, SampleRate, VerdictKey, VerdictNote, VerdictPass,
        VerdictState,
    },
};
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::{
    config::{LoadOptions, Loaded},
    git::Repo,
};
use snapshot::Snapshot;
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

/// The load options the process gives now, so a decision can confirm the config did not change
/// under the run.
pub type Reload<'a> = Box<dyn Fn() -> Option<LoadOptions> + 'a>;

/// Which targets a run may reuse a pass for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Rust targets that declare their inputs, which every run reuses unless told not to.
    Rust,
    /// Targets of every runner, also those that declare nothing, as `--cache` or the project asks.
    Every,
}

/// What one run's verdict decisions need: its config, home, project, run ID and run folder, the
/// languages that derive a target's own inputs, and which targets may reuse a pass.
pub struct Scope<'a> {
    pub loaded: &'a Loaded,
    pub home: &'a Home,
    pub project: &'a ProjectId,
    pub run_id: &'a str,
    pub dir: &'a fastgate_base::fs::claimed::Claimed,
    pub languages: &'a Languages<'a>,
    pub mode: Mode,
    /// Run every target fresh, and record which ones a verified pass would have let the run skip.
    pub shadow: bool,
}

pub struct Run<'a> {
    loaded: &'a Loaded,
    languages: &'a Languages<'a>,
    mode: Mode,
    answers: tools::Answers,
    reload: Reload<'a>,
    run_id: &'a str,
    dir: &'a fastgate_base::fs::claimed::Claimed,
    configs: Vec<PathBuf>,
    store: Results,
    /// The checkout, opened once, and where its index and its hints are. Every snapshot looks
    /// through it.
    place: Arc<Place<'a>>,
    /// The last look at the checkout's files. The next decision asks only what moved since.
    files: Option<Arc<Files>>,
    common_git_dir: PathBuf,
    /// The steps that the `parts` target running a target needs, by that target's name.
    above: BTreeMap<String, Vec<String>>,
    /// The targets a serial run looked up, each once.
    looked: BTreeSet<String>,
    /// The parts that ran fresh. A run's report holds only what they add up to.
    leaves: Vec<TargetReport>,
    pending: BTreeMap<String, Pending>,
    decisions: BTreeMap<String, (Option<VerdictKey>, VerdictNote)>,
    /// `Some` in shadow mode, which reuses nothing.
    shadow: Option<shadow::Ledger>,
    /// How often a matching pass is run fresh to verify it.
    sample: SampleRate,
    /// The targets whose matching pass is always run fresh to verify it.
    drawn: BTreeSet<String>,
    /// Starting snapshot digests captured before the run started any target, keyed by target name.
    starting_snapshots: BTreeMap<String, String>,
    /// When the run took the starting snapshots of its cacheable targets, as Unix `(secs, nanos)`,
    /// or `None` when it took none. A file that changed later is named when a shared build is
    /// older than it.
    run_started: Option<(i64, i64)>,
    /// Targets that used another target's build after their own inputs or compiler changed from
    /// the starting snapshot.
    stale_shared_build: Vec<(String, StaleSharedBuild)>,
    #[cfg(test)]
    snapshot_threads: Option<usize>,
}

/// What moved while the run was going for a target that used another target's build.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SharedChange {
    Files,
    Compiler,
    Both,
}

impl SharedChange {
    pub fn merge(self, other: Self) -> Self {
        if self == other { self } else { Self::Both }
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
}

pub type Notes = BTreeMap<String, VerdictNote>;

/// What a run's verdict decisions left: each considered target's note, any targets that used
/// another target's build after their own inputs or compiler changed, and in shadow mode every
/// target's shadow record.
#[derive(Default)]
pub struct Finished {
    pub notes: Notes,
    pub shadow: BTreeMap<String, Shadow>,
    pub stale_shared_build: Vec<(String, StaleSharedBuild)>,
}

struct Pending {
    attempt: Attempt,
    key: VerdictKey,
    before: Snapshot,
    environment: Vec<(OsString, OsString)>,
    /// The environment the target runs with, which a language's own tools run in too.
    launched: BTreeMap<String, String>,
    sampled: Option<VerdictPass>,
}

impl<'a> Run<'a> {
    pub fn new(run: Scope<'a>, reload: Reload<'a>) -> Option<Self> {
        let repo = Repo::open(&run.loaded.root).ok()?;
        let store = Results::open_verdict(run.home, run.project).ok()?;
        let keys = run.home.case_keys().ok()?;
        let excluded = run.loaded.project.cache.exclude.iter();
        let place = Place {
            compiled: &run.loaded.compiled,
            folder: store.folder().to_owned(),
            exclude: excluded.map(|name| name.value.clone()).collect(),
            hints: store.hints(&run.loaded.root),
            repo,
        };
        Some(Self {
            loaded: run.loaded,
            languages: run.languages,
            mode: run.mode,
            answers: tools::Answers::new(keys),
            reload,
            run_id: run.run_id,
            dir: run.dir,
            configs: run.loaded.consulted_files.keys().cloned().collect(),
            store,
            common_git_dir: place.repo.common_dir().ok()?,
            place: Arc::new(place),
            files: None,
            above: BTreeMap::new(),
            looked: BTreeSet::new(),
            leaves: Vec::new(),
            pending: BTreeMap::new(),
            decisions: BTreeMap::new(),
            shadow: run.shadow.then(shadow::Ledger::default),
            sample: decide::first_rate(),
            drawn: BTreeSet::new(),
            starting_snapshots: BTreeMap::new(),
            run_started: None,
            stale_shared_build: Vec::new(),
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
        if let Some(digest) = digest {
            self.starting_snapshots.insert(target.into(), digest);
        }
        self.run_started = started_at;
    }

    /// Runs every matching pass fresh to verify it, for a target whose coordinator already drew
    /// the verification sample.
    pub fn sample_every_match(&mut self) {
        self.sample = SampleRate::ALWAYS;
    }

    /// Installs pre-run `cargo metadata` answers captured by this run's coordinator.
    pub fn with_shared_metadata(&mut self, metadata: SharedMetadata) {
        self.answers.install_shared(metadata);
    }

    /// Returns the verified pre-run `cargo metadata` answers captured in this run, to hand to
    /// workers.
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
        let decisions = std::mem::take(&mut self.decisions);
        let reused = decisions
            .into_iter()
            .filter(|(_, (_, note))| note.state == VerdictState::Reused);
        self.keep_notes(reused)
    }

    /// Keeps each decision's note with the store, its reason masked as the run's output is.
    fn keep_notes(
        &self,
        decisions: impl IntoIterator<Item = (String, (Option<VerdictKey>, VerdictNote))>,
    ) -> Notes {
        let redactor = run_redactor(&self.loaded.config, None);
        decisions
            .into_iter()
            .map(|(name, (key, mut note))| {
                note.why = redactor.apply(&note.why);
                let _ = self
                    .store
                    .keep_verdict_note(&self.loaded.root, &name, key, note.clone());
                (name, note)
            })
            .collect()
    }

    fn config_matches(&self) -> bool {
        (self.reload)().is_some_and(|options| {
            config_unchanged(self.loaded, &options)
                && Repo::open(&self.loaded.root).is_ok_and(|repo| {
                    repo.prefix == self.place.repo.prefix
                        && repo
                            .common_dir()
                            .is_ok_and(|dir| dir == self.common_git_dir)
                })
        })
    }

    /// Stores the passes the run proved. `cap` says whether the run's unit kept clear of its hard
    /// memory cap, read once every target here has ended: an `Err` gives why no pass is stored,
    /// because an allocation the cap refused can end in a passing exit.
    pub fn finish(mut self, report: &Report, cap: Result<(), String>) -> Finished {
        let retired = fastgate_diag::exit_code(&report.diagnostics) == 0;
        let leaves = std::mem::take(&mut self.leaves);
        let ended_targets: Vec<&TargetReport> = report.targets.iter().chain(&leaves).collect();
        // The tools answered before the commands ran. Asking again after them is what lets a
        // compiler that changed during the run refuse the store.
        self.answers.reset();
        let mut jobs: Vec<(usize, Pending)> = Vec::new();
        let mut skipped: BTreeMap<usize, Cow<'static, str>> = BTreeMap::new();
        for (index, target) in ended_targets.iter().enumerate() {
            let Some(pending) = self.pending.remove(&target.name) else {
                continue;
            };
            if !retired {
                skipped.insert(index, Cow::Borrowed("the run did not retire cleanly"));
            } else if let Err(why) = &cap {
                skipped.insert(index, Cow::Owned(why.clone()));
            } else {
                jobs.push((index, pending));
            }
        }
        let ended = self.ended(jobs.iter().map(|(_, pending)| &pending.before.files));
        let reader = self.reader();
        let afters = decide::run_parallel(&jobs, self.snapshot_width(), |(index, pending)| {
            let name = &ended_targets[*index].name;
            let _snap = fastgate_base::trace::target_span("cache_store_snapshot", name);
            let mut moments = ended.iter();
            let moment = moments.find(|(files, _)| Arc::ptr_eq(files, &pending.before.files));
            let (_, listing) = moment.expect("each look has its moment after");
            let listing = listing.as_ref().map_err(Clone::clone)?;
            reader.snapshot(name, &pending.environment, &pending.launched, listing)
        });
        let mut ready: BTreeMap<usize, (Pending, Result<Snapshot, Unkeyable>)> = jobs
            .into_iter()
            .zip(afters)
            .map(|((index, pending), after)| (index, (pending, after)))
            .collect();
        for (index, target) in ended_targets.iter().enumerate() {
            let publication = if let Some(reason) = skipped.remove(&index) {
                Some(Ok(reason))
            } else {
                ready.remove(&index).map(|(pending, after)| {
                    after
                        .and_then(|after| self.publish(target, pending, after))
                        .map(Cow::Borrowed)
                })
            };
            // By default a run reports only the targets it considered, so a run with nothing
            // eligible reads as it did before reuse.
            if self.mode == Mode::Rust
                && publication.is_none()
                && !self.decisions.contains_key(&target.name)
            {
                continue;
            }
            let (loaded, mode) = (self.loaded, self.mode);
            let (_, note) = self
                .decisions
                .entry(target.name.clone())
                .or_insert_with(|| {
                    (
                        None,
                        fresh(unpermitted_reason_for(loaded, &target.name, mode)),
                    )
                });
            if let Some(result) = publication {
                note.why.push_str(". ");
                match result {
                    Ok(reason) => note.why.push_str(&reason),
                    Err(why) => note.why.push_str(&why.0),
                }
            } else if note.state == VerdictState::Reused && target.reused.is_none() {
                *note = fresh("the run could not retain the reuse evidence");
            }
        }
        let redactor = run_redactor(&self.loaded.config, None);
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
            notes,
            shadow,
            stale_shared_build,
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

    fn publish(
        &mut self,
        target: &TargetReport,
        pending: Pending,
        after: Snapshot,
    ) -> Result<&'static str, Unkeyable> {
        if !self.config_matches() {
            return Ok("config changed during the run");
        }
        if proof::built_other_than_keyed(
            self.loaded.config.runs.get(&target.name),
            target.build_mode,
        ) {
            return Ok(
                "the target built alone after its group's build failed, so its pass is not stored",
            );
        }
        pending.before.verify_unchanged(&after)?;
        if let Some(shared) = &target.shared_build
            && let Some((why, change)) = proof::shared_build_check(
                shared,
                &pending.before,
                self.starting_snapshots
                    .get(&target.name)
                    .map(String::as_str),
            )
        {
            if let Some(change) = change {
                let files = if change == SharedChange::Compiler {
                    Vec::new()
                } else {
                    self.changed_files_since(&pending.before)
                };
                self.stale_shared_build
                    .push((target.name.clone(), StaleSharedBuild { change, files }));
            }
            return Ok(why);
        }
        let extra_stamps = match &target.compiled_inputs {
            Some(compiled) => compiled::extra_compiled_stamps(
                compiled,
                &self.loaded.root,
                &after.inputs,
                (
                    &self.loaded.config.runs[&target.name].env,
                    &pending.launched,
                ),
            )
            .map_err(Unkeyable)?,
            None => Vec::new(),
        };
        let pass = self.proved_pass(target);
        let agreed = pending.sampled.as_ref().map(|sampled| {
            pass.as_ref().is_some_and(|(now, _)| {
                now.counts.passed == sampled.counts.passed
                    && now.counts.skipped == sampled.counts.skipped
                    && now.cases == sampled.cases
            })
        });
        if let (Some(ledger), Some(agreed)) = (self.shadow.as_mut(), agreed) {
            ledger.compared(&target.name, agreed);
        }
        if agreed == Some(false) {
            let disabled = self
                .store
                .disable_verdict(&pending.attempt, "a sampled run disagreed with its verdict");
            return Ok(if disabled.is_ok() {
                "the sample disagreed and disabled reuse"
            } else {
                "the sample disagreed but its cache state could not be retired"
            });
        }
        if let Some((pass, report)) = pass {
            let _write = fastgate_base::trace::target_span("cache_store_write", &target.name);
            let mut artifacts: Vec<InputStamp> = report.into_iter().collect();
            artifacts.extend(extra_stamps);
            let saved = self.store.remember_verdict(
                &self.loaded.root,
                &pending.attempt,
                &pending.key,
                pass,
                artifacts,
            );
            if saved.is_ok() {
                return Ok("a verified pass was stored");
            }
            return Ok("the pass could not be stored");
        }
        Ok("the report did not prove a complete zero-retry pass")
    }

    /// Up to three of the target's files that changed after the run began.
    fn changed_files_since(&self, before: &Snapshot) -> Vec<String> {
        let Some(boundary) = self.run_started else {
            return Vec::new();
        };
        let redactor = run_redactor(&self.loaded.config, None);
        before
            .inputs
            .changed_since(boundary, 3)
            .into_iter()
            .map(|path| {
                let shown = path
                    .strip_prefix(&self.loaded.root)
                    .unwrap_or(&path)
                    .display()
                    .to_string();
                redactor.apply(&shown)
            })
            .collect()
    }
}

/// Why a target the run never looked up reuses nothing.
fn unpermitted_reason_for(loaded: &Loaded, target: &str, mode: Mode) -> Cow<'static, str> {
    permit::refusal(loaded, target, mode)
        .unwrap_or_else(|| "a run of chosen cases or packages reuses no whole pass".into())
}

impl Run<'_> {
    /// Whether the config permits reusing a pass of `target` in this run.
    pub(crate) fn permits(&self, target: &str) -> bool {
        permit::refusal(self.loaded, target, self.mode).is_none()
    }

    /// Decides each of `asked`, whose commands a `parts` target runs after the steps `above`. A
    /// target asked about twice in one run is keyed by neither, because the two can follow
    /// different steps and the run stores one pass by name.
    pub(crate) fn look_up(
        &mut self,
        asked: Vec<(String, BTreeMap<String, String>)>,
        above: &[String],
    ) -> BTreeMap<String, Reused> {
        let mut once = Vec::new();
        for (target, environment) in asked {
            if self.looked.insert(target.clone()) {
                self.above.insert(target.clone(), above.to_vec());
                once.push((target, environment));
            } else {
                self.pending.remove(&target);
            }
        }
        if once.is_empty() {
            return BTreeMap::new();
        }
        self.decide_all(&once).reused
    }

    /// Keeps why `target` is not looked up.
    pub(crate) fn refuse(&mut self, target: &str, why: impl Into<String>) {
        self.decisions.insert(target.into(), (None, fresh(why)));
    }

    /// Keeps what a part that ran fresh proved, until the run stores its passes.
    pub(crate) fn part_ended(&mut self, part: &TargetReport) {
        if self.pending.contains_key(&part.name) {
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
        self.starting_snapshots = self.snapshots(asked);
    }

    /// A target of a multi-target serial run ran its commands, which may have changed a tool that
    /// the next target's key names.
    pub(crate) fn commands_ran(&mut self) {
        self.answers.reset();
    }
}

fn unix_now() -> Option<(i64, i64)> {
    let since = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    Some((
        since.as_secs().try_into().ok()?,
        i64::from(since.subsec_nanos()),
    ))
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
            && current.project == loaded.project
            && current.consulted_files == loaded.consulted_files
    })
}

fn fresh(why: impl Into<String>) -> VerdictNote {
    VerdictNote {
        state: VerdictState::Fresh,
        why: why.into(),
        changed: Vec::new(),
        changed_environment: ChangedEnvironment::Unchanged,
        origin: None,
        unwatched: Vec::new(),
    }
}

#[cfg(test)]
mod compiled_tests;
#[cfg(test)]
mod decide_tests;
#[cfg(test)]
mod proof_tests;
#[cfg(test)]
mod tests;
