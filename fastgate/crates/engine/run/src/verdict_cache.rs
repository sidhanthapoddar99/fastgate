//! The run's reused verdicts: Rust targets by default, and command targets whose inputs are
//! declared when the run asks. No cache fault can replace the runner's judgment.

mod answered;
mod compiled;
mod decide;
mod key;
mod proof;
mod shadow;
mod tools;

pub use answered::{Answer, Answered};
pub use decide::{Decided, Reused};
pub use shadow::{Agreement, Binary, LastPass, Shadow};
pub use tools::SharedMetadata;

use crate::language::{Languages, PassInputs};
use crate::session::{Report, ReusedPass, TargetReport, run_redactor};
use fastgate_cache::{
    Unkeyable,
    declared::{self, Derived, Listing, RunInputs},
    input::InputStamp,
    ordinary::{
        Attempt, ChangedEnvironment, Results, SampleRate, VerdictKey, VerdictNote, VerdictPass,
        VerdictState,
    },
};
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::{
    config::{Config, LoadOptions, Loaded, RunKind, RustTest, keys::target::CacheInputs},
    git::Repo,
};
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    path::PathBuf,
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
    /// Rust targets and command targets whose inputs are declared, as `--cache` asks.
    Declared,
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
    /// The project reads a test database or an external tree, which command keys do not cover.
    external_state: bool,
    answers: tools::Answers,
    reload: Reload<'a>,
    run_id: &'a str,
    dir: &'a fastgate_base::fs::claimed::Claimed,
    configs: Vec<PathBuf>,
    store: Results,
    tree: Option<String>,
    /// The checkout, opened once; every snapshot lists its inputs through it.
    repo: Repo,
    common_git_dir: PathBuf,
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

/// The read-only, thread-safe view of a run that taking a snapshot reads. `Run` itself holds a
/// `Reload` box and a shadow ledger that need not be `Sync`.
#[derive(Clone, Copy)]
struct Reader<'a> {
    loaded: &'a Loaded,
    languages: &'a Languages<'a>,
    answers: &'a tools::Answers,
    configs: &'a [PathBuf],
    repo: &'a Repo,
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

/// The inputs of a target at one moment, and the facts its language named that no file holds.
struct Snapshot {
    inputs: RunInputs,
    facts: Vec<(String, String)>,
}

impl Snapshot {
    fn verify_unchanged(&self, after: &Self) -> Result<(), Unkeyable> {
        self.inputs.verify_verdict_unchanged(&after.inputs)?;
        if self.toolchain_digest() != after.toolchain_digest() {
            return Err(Unkeyable("the toolchain changed during the command".into()));
        }
        if self.facts != after.facts {
            return Err(Unkeyable(
                "the packages or their test targets changed during the command".into(),
            ));
        }
        Ok(())
    }

    /// Two SHA-256 hex digests joined by `:`, covering (1) every stamp with its filesystem
    /// observation and the non-compiler facts, and (2) the compiler and Cargo version facts, so a
    /// change to only the compiler is never reported as a file change.
    pub(super) fn digest(&self) -> String {
        format!("{}:{}", self.inputs_digest(), self.toolchain_digest())
    }

    pub(super) fn inputs_digest(&self) -> String {
        let mut hash = Sha256::new_with_prefix(b"fastgate-snapshot-inputs-v1\0");
        self.inputs.feed_verdict_state(&mut hash);
        self.with_facts(hash, false)
    }

    pub(super) fn toolchain_digest(&self) -> String {
        let hash = Sha256::new_with_prefix(b"fastgate-snapshot-toolchain-v1\0");
        self.with_facts(hash, true)
    }

    /// The digest of `hash` with the compiler and Cargo facts, or with every other one, added.
    fn with_facts(&self, mut hash: Sha256, toolchain: bool) -> String {
        for (key, value) in &self.facts {
            if is_toolchain_fact(key) != toolchain {
                continue;
            }
            for part in [key, value] {
                hash.update((part.len() as u64).to_le_bytes());
                hash.update(part.as_bytes());
            }
        }
        fastgate_base::hex::encode(hash.finalize())
    }

    pub(super) fn compiler(&self) -> Option<&str> {
        self.facts
            .iter()
            .find(|(key, _)| key == "rustc")
            .map(|(_, value)| value.as_str())
    }
}

fn is_toolchain_fact(key: &str) -> bool {
    matches!(key, "rustc" | "cargo")
}

impl<'a> Run<'a> {
    pub fn new(run: Scope<'a>, reload: Reload<'a>) -> Option<Self> {
        let repo = Repo::open(&run.loaded.root).ok()?;
        let store = Results::open_verdict(run.home, run.project).ok()?;
        let keys = run.home.case_keys().ok()?;
        Some(Self {
            loaded: run.loaded,
            languages: run.languages,
            mode: run.mode,
            external_state: !run.loaded.config.external.is_empty()
                || !run.loaded.project.database.is_empty(),
            answers: tools::Answers::new(keys),
            reload,
            run_id: run.run_id,
            dir: run.dir,
            configs: run.loaded.consulted_files.keys().cloned().collect(),
            store,
            tree: repo.head_tree().ok().flatten(),
            common_git_dir: repo.common_dir().ok()?,
            repo,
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

    fn reader(&self) -> Reader<'_> {
        Reader {
            loaded: self.loaded,
            languages: self.languages,
            answers: &self.answers,
            configs: &self.configs,
            repo: &self.repo,
        }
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
                    repo.prefix == self.repo.prefix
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
        // The tools answered before the commands ran. Asking again after them is what lets a
        // compiler that changed during the run refuse the store.
        self.answers.reset();
        // Every command has ended, so one listing serves every target's second snapshot.
        let mut jobs: Vec<(usize, Pending)> = Vec::new();
        let mut skipped: BTreeMap<usize, Cow<'static, str>> = BTreeMap::new();
        for (index, target) in report.targets.iter().enumerate() {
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
        let ended = Listing::of(&self.loaded.compiled);
        let reader = self.reader();
        let afters = decide::run_parallel(&jobs, self.snapshot_width(), |(index, pending)| {
            let name = &report.targets[*index].name;
            let _snap = fastgate_base::trace::target_span("cache_store_snapshot", name);
            reader.snapshot(
                name,
                &pending.environment,
                &pending.launched,
                pending.before.inputs.stamps(),
                &ended,
            )
        });
        let mut ready: BTreeMap<usize, (Pending, Result<Snapshot, Unkeyable>)> = jobs
            .into_iter()
            .zip(afters)
            .map(|((index, pending), after)| (index, (pending, after)))
            .collect();
        for (index, target) in report.targets.iter().enumerate() {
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
            let loaded = self.loaded;
            let (_, note) = self
                .decisions
                .entry(target.name.clone())
                .or_insert_with(|| (None, fresh(unpermitted_reason_for(loaded, &target.name))));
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
                &pending.launched,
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
                after.inputs.into_stamps(),
                artifacts,
            );
            if saved.is_ok()
                && let Some(tree) = &self.tree
            {
                self.store
                    .keep_tree_prior(&self.loaded.root, &target.name, tree, &pending.key);
            }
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

/// Whether a tree outside the checkout names the target, or a `parts` target that runs it.
fn reads_external(config: &Config, target: &str) -> bool {
    let mut readers = config.external.iter().flat_map(|tree| &tree.targets);
    readers.any(|by| config.execution_names(by).any(|name| name == target))
}

/// Why the target may reuse no pass. A Rust target names the declaration that stops it.
fn unpermitted_reason_for(loaded: &Loaded, target: &str) -> &'static str {
    if cache_inputs(loaded, target) == CacheInputs::Never {
        return ALWAYS_RUNS;
    }
    let rust = match loaded.config.runs.get(target).map(|run| &run.kind) {
        Some(RunKind::Rust(rust)) => refusal(loaded, target, rust),
        _ => None,
    };
    rust.unwrap_or("no whole-target proof was available for this runner or selection")
}

const ALWAYS_RUNS: &str = "the target sets `cache-inputs = \"never\"`, so it always runs";

fn cache_inputs(loaded: &Loaded, target: &str) -> CacheInputs {
    let definition = loaded.project.target.get(target);
    definition.map_or_else(CacheInputs::default, |target| target.value.cache_inputs)
}

/// Why the target's `cache-inputs` lets it reuse no pass, or `None` when it may. Every runner asks
/// here and nowhere else.
fn undeclared(loaded: &Loaded, target: &str) -> Option<&'static str> {
    match cache_inputs(loaded, target) {
        CacheInputs::Declared => None,
        CacheInputs::Never => Some(ALWAYS_RUNS),
        // The switch to reuse by default is this one arm: it may give `None` as soon as the key of
        // a target that declares nothing holds every file Git tracks or would add. Before that a
        // file nobody declared could change under an old pass.
        CacheInputs::Auto => Some("the target does not set `cache-inputs = \"declared\"`"),
    }
}

/// What the project declares that stops the reuse of a Rust target's pass. The key holds the
/// packages the target builds, but its tests and build scripts can read any file, such as one named
/// from `CARGO_MANIFEST_DIR/..`. Only the project can say nothing outside its packages, `reads` and
/// `owns` is read, so the target must declare its inputs. It opts out with
/// `path-independent = false`. A case wrapper or an external tree reaches state the key does not
/// hold.
fn refusal(loaded: &Loaded, target: &str, rust: &RustTest) -> Option<&'static str> {
    if let Some(why) = undeclared(loaded, target) {
        return Some(why);
    }
    let path_independent = (loaded.project.target.get(target))
        .and_then(|definition| definition.value.path_independent.as_ref());
    if path_independent.is_some_and(|setting| !setting.value) {
        return Some("the target sets `path-independent = false`");
    }
    if !rust.case_wrap.is_empty() {
        return Some("the target sets `case-wrap`, whose external state is outside the pass key");
    }
    reads_external(&loaded.config, target)
        .then_some("the target reads an external tree outside the pass key")
}

impl Reader<'_> {
    /// The target's inputs now, listed and stamped through `listing`, which every snapshot of the
    /// same moment shares across threads.
    fn snapshot(
        &self,
        target: &str,
        environment: &[(OsString, OsString)],
        launched: &BTreeMap<String, String>,
        prior: &[InputStamp],
        listing: &Listing<'_>,
    ) -> Result<Snapshot, Unkeyable> {
        fastgate_base::trace::record_input_snapshot();
        let loaded = self.loaded;
        let run = &loaded.config.runs[target];
        let cargo = ["cargo".to_owned()];
        let (tools, derived) = match &run.kind {
            RunKind::Command { argv, .. } => (&argv[..1], None),
            RunKind::Rust(_) => {
                let derived = self
                    .languages
                    .pass_inputs(&loaded.root, run, launched, &|query| {
                        self.answers.ask(query, environment, launched)
                    })
                    .ok_or_else(|| Unkeyable("the language gives no pass proof".into()))?
                    .map_err(Unkeyable)?;
                (&cargo[..], Some(derived))
            }
            _ => return Err(Unkeyable("the runner has no whole-target proof".into())),
        };
        let request = declared::Request {
            root: &loaded.root,
            cwd: run.cwd.as_deref().unwrap_or(&loaded.root),
            compiled: &loaded.compiled,
            targets: [target].into(),
            tools,
            configs: self.configs,
            search: &declared::search(environment),
            project: &loaded.project,
            repo: Some(self.repo),
        };
        let until = Instant::now() + Duration::from_secs(4);
        let Some(PassInputs {
            folders,
            files,
            facts,
            // The stamps below read only what Git tracks or would add.
            ignored: _,
        }) = derived
        else {
            let inputs = declared::collect_shared_verdict(&request, None, listing, prior, until)?;
            return Ok(Snapshot {
                inputs,
                facts: Vec::new(),
            });
        };
        let derived = Derived {
            folders: &folders,
            files: &files,
        };
        let inputs =
            declared::collect_shared_verdict(&request, Some(&derived), listing, prior, until)?;
        Ok(Snapshot { inputs, facts })
    }
}

impl Run<'_> {
    /// Whether the target's declaration permits verdict reuse for this invocation.
    pub(crate) fn permits(&self, target: &str) -> bool {
        let Some(run) = self.loaded.config.runs.get(target) else {
            return false;
        };
        match &run.kind {
            RunKind::Rust(rust) => refusal(self.loaded, target, rust).is_none(),
            RunKind::Command { .. } => {
                self.mode == Mode::Declared
                    && !self.external_state
                    && undeclared(self.loaded, target).is_none()
                    && self.loaded.target_path_independent(target)
            }
            _ => false,
        }
    }

    pub(crate) fn lookup(
        &mut self,
        target: &str,
        environment: &BTreeMap<String, String>,
    ) -> Option<(ReusedPass, usize)> {
        let asked = [(target.to_owned(), environment.clone())];
        self.decide_all(&asked).reused.remove(target)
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
