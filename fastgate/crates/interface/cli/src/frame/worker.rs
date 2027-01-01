//! The selected work a supervised worker may replay.

use crate::selection::unseen::{Seen, Sight};
use fastgate_base::fs::file::FileId;
use fastgate_link::{Link, report::Report};
use fastgate_run::verdict_cache::{Answered, Waited};
use fastgate_schedule::model::Limits;
use fastgate_schedule::model::Registration;
use fastgate_workspace::config::Loaded;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::io;

mod start;
pub(crate) use start::{Look, Start, Starts};

/// What a command hands each worker it starts.
#[derive(Serialize, Deserialize)]
struct Handed<P> {
    #[serde(flatten)]
    plan: P,
    /// The files that the command a person started writes its own output to.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    own_output: Vec<FileId>,
}

/// The file that hands a worker its plan, which only this account can read. The command line names
/// it and never holds the plan itself, because a plan grows with the project, such as by a stamp of
/// each folder a target reads, and every system limits how long a command line may be. The file is
/// with the queue's own, because a run's temporary folder is one its tests can fill and are
/// measured by, and its log folder is a person's to read. It is removed when this drops.
pub(super) struct PlanFile(tempfile::TempPath);

impl PlanFile {
    pub(super) fn write(
        lease: &fastgate_queue::Lease,
        plan: &WorkerPlan,
        own_output: &[FileId],
    ) -> io::Result<Self> {
        let mut writer = io::BufWriter::new(lease.hand_over()?);
        let own_output = own_output.to_vec();
        let handed = Handed { plan, own_output };
        serde_json::to_writer(&mut writer, &handed)?;
        let file = writer
            .into_inner()
            .map_err(io::IntoInnerError::into_error)?;
        Ok(Self(file.into_temp_path()))
    }

    pub(super) fn path(&self) -> &std::path::Path {
        &self.0
    }
}

/// In the worker: the plan in the file at `path`, and the files of the command's own output.
pub(super) fn read_plan(path: &std::path::Path) -> io::Result<(WorkerPlan, Vec<FileId>)> {
    let handed: Handed<WorkerPlan> = serde_json::from_slice(&std::fs::read(path)?)?;
    Ok((handed.plan, handed.own_output))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "worker", content = "plan", rename_all = "snake_case")]
pub(crate) enum WorkerPlan {
    Gate {
        binding: String,
        /// The test targets the gate settled from their stored passes before it asked the queue.
        #[serde(default, skip_serializing_if = "Answered::is_empty")]
        answered: Answered,
        /// Command passes to confirm after admission, separate from test targets.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        commands: Option<Box<Answered>>,
        /// The native and command units that the gate's own look drew for a verification sample:
        /// each runs fresh.
        #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
        drawn: BTreeSet<String>,
        /// What the starter's selection found out about the files that Git does not list.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seen: Option<Seen>,
        /// Names the state of the checkout's files that `answered` was settled for, when something
        /// stands for them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        files: Option<String>,
    },
    Native {
        binding: String,
        /// The units that the check's starter drew for a verification sample: each runs fresh.
        #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
        drawn: BTreeSet<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seen: Option<Seen>,
    },
    Run {
        targets: Vec<String>,
        coordinator: Option<Coordinator>,
        /// A supervisor tracking leaf memory without a live display.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        peaks_only: bool,
        /// A cap stop can restart this run. Preserve prior test failures.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        retryable: bool,
        /// The build lane the run's starter took before it asked the queue, or why it took none.
        /// `None` when it was not asked to.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lane: Option<Result<fastgate_run::placement::Lane, String>>,
        /// Which of `targets` the run's starter settled before it asked the queue, so this worker
        /// only reports them, and which it drew for a verification sample.
        #[serde(default, skip_serializing_if = "Answered::is_empty")]
        answered: Answered,
        /// Whether it is a rung of a gate that may borrow the threads the reserve keeps free.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        borrows: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seen: Option<Seen>,
    },
    Target {
        job: Box<TargetJob>,
        leaf: Box<LeafWork>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TargetJob {
    pub selection: Vec<String>,
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
    pub registration: Registration,
    pub coordinator: Coordinator,
    pub run: fastgate_base::RunId,
    pub threads: u32,
    pub builds: BuildFolder,
    /// The memory that all of the run's builds and test processes share.
    pub allowance: fastgate_schedule::run_table::Allowance,
    pub logs: LogDirectory,
    /// What the run's selection found out about the files that Git does not list.
    pub seen: Seen,
}

/// What the coordinator hands the worker of a leaf beside its job.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LeafWork {
    /// Only this worker can ask its owner to start the bound services.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared: Option<fastgate_link::events::Endpoint>,
    /// How a Rust target builds beside the run's other targets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<BuildShare>,
    /// Whether the target runs fresh to verify a matching verified pass, because its coordinator
    /// drew it for a verification sample when it decided reuse for the whole run.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sample: bool,
    /// Pre-run `cargo metadata` answers captured by the coordinator, sealed by SHA-256 digest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared_metadata: Option<fastgate_run::verdict_cache::SealedFile>,
    /// Pre-run `before`-snapshots and checkout look captured by the coordinator for wave-0 workers,
    /// sealed by SHA-256 digest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_handoff: Option<fastgate_run::verdict_cache::SealedFile>,
    /// Pre-run raw listing of ignored folders captured by the coordinator for every worker of the
    /// run, sealed by SHA-256 digest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch_listing: Option<fastgate_run::verdict_cache::SealedFile>,
    /// What the run waited for in vain, so that no worker waits for it again.
    #[serde(default, skip_serializing_if = "Waited::is_empty")]
    pub waited: Waited,
    /// The recipes that the leaves without a result waited for when this one started. One that opens
    /// what they make may run beside it.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub beside: BTreeSet<String>,
    /// What the coordinator knew of this leaf before the work that its worker may use, when it
    /// looked at it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<Start>,
    /// Whether a leaf of the run may store a pass. Every worker learns it, so a builder that
    /// stores none itself still names its compiler.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shares_passes: bool,
    /// When the run began, for one that is a rung of a gate, whose grant is older than that. In
    /// milliseconds since 1970.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate_run_began_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub retryable: bool,
    /// Digest of this leaf's Rust package scope, so a worker whose recipe mismatches can tell
    /// whether its Rust packages or its settings changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rust_scope_digest: Option<String>,
}

/// Where every Cargo build of a run goes, decided once for all of its targets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum BuildFolder {
    /// The pinned folder for optional incremental copies inside the run's spare memory.
    Ram(std::path::PathBuf),
    Read(std::path::PathBuf, String),
    /// In the build lane the run holds.
    Lane(fastgate_run::placement::Lane),
    /// Where Cargo puts them on disk, and why.
    Disk(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Coordinator {
    pub run: fastgate_base::RunId,
    pub supervisor: (u32, u64),
}

impl Coordinator {
    pub(crate) fn current(run: fastgate_base::RunId) -> fastgate_diag::Result<Self> {
        let supervisor = fastgate_link::this_process().map_err(|e| no_start_time(&e))?;
        Ok(Self { run, supervisor })
    }

    /// Whether the coordinator this plan names started this worker and still runs.
    pub(crate) fn is_parent(&self) -> bool {
        fastgate_link::is_parent(self.supervisor)
    }
}

/// Why a coordinator could not name itself, in the words and code the queue gives for its own
/// start time.
fn no_start_time(why: &io::Error) -> Box<fastgate_diag::Diagnostic> {
    fastgate_queue::machine::procs::unnamed_self(&why.to_string())
}

/// The identity of the coordinator's log folder, by which a worker knows that it opened the same.
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub(crate) struct LogDirectory(pub (u64, u64));

/// A Rust target's place among the run's builds, which go one at a time, each on all its threads.
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub(crate) struct BuildShare {
    /// The most threads the whole run may get. The table of its slots says how many it has now.
    pub threads: u32,
    /// The target's part of the run's threads, which each of its cases is told it may use.
    pub part: u32,
    /// The target's place in the run's order, which has the longest target first. Of the builds that
    /// wait, the first goes next.
    pub place: u32,
}

impl TargetJob {
    /// The leaf's name: the target's part, or the whole target.
    pub(crate) fn leaf(&self) -> &str {
        self.part.as_ref().unwrap_or(&self.target)
    }
}

impl LeafWork {
    /// How the Rust builds of the leaf of `job` take their turn.
    pub(crate) fn funding(&self, job: &TargetJob) -> Option<fastgate_lang_rust::jobs::Funding> {
        self.build.map(|build| fastgate_lang_rust::jobs::Funding {
            member: job.run.as_str().to_owned(),
            width: build.threads,
            part: build.part,
            place: build.place,
            // A target that is alone in its run needs no coordinator, and so no worker.
            alone: false,
            allowance: Some(job.allowance),
        })
    }
}

impl WorkerPlan {
    pub(crate) fn retryable(&self) -> bool {
        match self {
            Self::Run { retryable, .. } => *retryable,
            Self::Target { leaf, .. } => leaf.retryable,
            _ => false,
        }
    }

    /// Whether the worker runs targets for a gate, whose every rung has a coordinator.
    pub(crate) fn of_gate(&self) -> bool {
        match self {
            Self::Run { coordinator, .. } => coordinator.is_some(),
            Self::Target { leaf, .. } => leaf.gate_run_began_ms.is_some(),
            Self::Gate { .. } | Self::Native { .. } => false,
        }
    }

    /// When the worker's run began in the older grant of its gate, in milliseconds since 1970.
    /// `started`: when the command of this process did. `None` where the run is no rung of a gate.
    pub(crate) fn gate_run_began_ms(&self, started: std::time::SystemTime) -> Option<u64> {
        match self {
            Self::Target { leaf, .. } => leaf.gate_run_began_ms,
            _ => (self.of_gate()).then(|| fastgate_base::time::unix_ms(started).unwrap_or(0)),
        }
    }

    pub(crate) fn matches_run_selection(&self, selected: &[String]) -> bool {
        match self {
            Self::Gate { .. } | Self::Native { .. } => false,
            Self::Run { targets, .. } => targets == selected,
            Self::Target { job, .. } if self.of_gate() => {
                job.selection == selected && selected.iter().any(|name| name == &job.target)
            }
            Self::Target { job, .. } => selected.iter().any(|name| name == &job.target),
        }
    }

    /// The units beside the test targets that the starter drew for a verification sample.
    pub(crate) fn drawn(&self) -> BTreeSet<String> {
        match self {
            Self::Native { drawn, .. } | Self::Gate { drawn, .. } => drawn.clone(),
            _ => BTreeSet::new(),
        }
    }

    /// The state of the checkout's files that a gate's starter settled its answers for.
    pub(crate) fn files(&self) -> Option<&str> {
        match self {
            Self::Gate { files, .. } => files.as_deref(),
            _ => None,
        }
    }

    /// What was settled before the queue, for the worker that runs the rest.
    pub(crate) fn answered(&self) -> Answered {
        match self {
            Self::Gate { answered, .. } | Self::Run { answered, .. } => answered.clone(),
            Self::Native { .. } | Self::Target { .. } => Answered::default(),
        }
    }

    /// How a command, or its worker with a `plan`, learns what changed that Git does not list. A
    /// worker looks again, because the command may have waited, but not once targets run.
    pub(crate) fn sight(plan: Option<&Self>) -> Sight<'_> {
        match plan {
            Some(Self::Target { job, .. }) => Sight::Told(&job.seen),
            Some(Self::Gate { seen, .. } | Self::Native { seen, .. } | Self::Run { seen, .. }) => {
                Sight::Save(seen.as_ref())
            }
            None => Sight::Save(None),
        }
    }

    pub(crate) fn target(&self) -> Option<&TargetJob> {
        match self {
            Self::Gate { .. } | Self::Native { .. } | Self::Run { .. } => None,
            Self::Target { job, .. } => Some(job),
        }
    }
}

/// What a leaf's worker tells its coordinator beside its report.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LeafEvidence {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deferred: Option<fastgate_run::verdict_cache::DeferredPass>,
    pub reason: Option<fastgate_run::session::StopReason>,
    pub filter_missed: bool,
    /// The texts of a filter of several that took none of the leaf's cases.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unmatched: Vec<String>,
    pub cases: Vec<fastgate_analytics::timings::CaseRow>,
    /// Of a part. A whole target's go with its history.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub listed: Vec<crate::runview::listed::Cases>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale_shared_build: Option<fastgate_run::verdict_cache::StaleSharedBuild>,
}

/// In a worker, before it checks a seal or writes: takes over what the tools told the command so
/// far, which its stdout holds from the offset `start` on.
pub(crate) fn receive_known(start: usize) {
    if let Some(handed) = fastgate_link::report::handed()
        && let Some(known) = handed.get(start..)
    {
        crate::languages::receive(known);
    }
}

/// Digest of one leaf's Rust package scope, for telling a package-scope change from a settings
/// change when a target worker's recipe differs.
pub(crate) fn rust_scope_digest(
    scope: Option<&fastgate_workspace::config::RustScope>,
) -> Option<String> {
    let scope = scope?;
    let text = format!("{scope:?}");
    Some(fastgate_base::hex::encode(Sha256::digest(text.as_bytes())))
}

/// The shared half of a one-job recipe, computed once per run and combined with each check's own
/// settings in [`SharedRecipe::for_job`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct SharedRecipe([u8; 32]);

// The queue rechecks these two live settings. They can change between
// launching two workers without changing what either worker must execute.
fn fixed_limits(limits: &Limits) -> impl std::fmt::Debug {
    let Limits {
        reserve_cpu: _,
        reserve_memory: _,
        memory_floor,
        disk_floor,
        starve_after,
        lends,
    } = *limits;
    (memory_floor, disk_floor, starve_after, lends)
}

impl SharedRecipe {
    pub(crate) fn new(loaded: &Loaded, limits: &Limits) -> Self {
        let fastgate_workspace::config::Config {
            project_id,
            // Only the starter's end-of-run report reads whether to show insights.
            show_insights: _,
            strip_session_env,
            strict_env,
            reuse,
            // Native typecheck (`checks`) only; test workers never read it.
            keeps_tsc: _,
            pass_env,
            budget,
            fail_fast,
            log,
            // Gate-only settings.
            gate_without: _,
            gate_empty: _,
            gate_without_paths: _,
            // Merge-only settings.
            merge: _,
            // Gate and `vulnerabilities` command only.
            vulnerabilities: _,
            // Gate and `inspect` rules only.
            project_rules: _,
            // Gate and `secrets` command only.
            secrets: _,
            // Selection model across all boundaries; a target worker re-selects and checks its job.
            model: _,
            // Per-job: hashed for `job.target` and `job.leaf()` in `for_job`.
            runs: _,
            // Per-job: hashed for `job.target` and `job.leaf()` in `for_job`.
            fresh_results: _,
            // Whole-project dependency graph; the coordinator already scheduled this leaf.
            graph: _,
            // Native lint/typecheck checks only; test workers never run them.
            checks: _,
            // Per-job: hashed for the steps this job's runs need in `for_job`.
            steps: _,
            open_secrets,
            // Per-job: hashed for `config.recipes.needed([leaf])` in `for_job`.
            recipes: _,
            rust,
        } = &loaded.config;
        let shared = format!(
            "{:?}",
            (
                (
                    &loaded.root,
                    &loaded.file,
                    (!loaded.project.resource.is_empty()).then(|| loaded.container_memory()),
                    fixed_limits(limits),
                    project_id,
                    strip_session_env,
                    strict_env,
                ),
                (reuse, pass_env, budget, fail_fast, log, open_secrets, rust),
            )
        );
        Self(Sha256::digest(shared.as_bytes()).into())
    }

    pub(crate) fn for_job(
        &self,
        loaded: &Loaded,
        job: &TargetJob,
        rust_scopes: &std::collections::BTreeMap<String, fastgate_workspace::config::RustScope>,
    ) -> Recipe {
        let target = job.target.as_str();
        let leaf = job.leaf();
        let target_run = loaded.config.runs.get(target);
        let leaf_run = loaded.config.runs.get(leaf);
        let fresh = (
            loaded.config.fresh_results.contains(target),
            loaded.config.fresh_results.contains(leaf),
        );
        let steps = job_steps(loaded, target_run, leaf_run);
        let targets = encode_or_debug(&(
            loaded.project.target.get(target),
            loaded.project.target.get(leaf),
        ));
        let resources = job_resources(loaded, target_run, leaf_run);
        let recipes = job_recipes(loaded, leaf);
        let own = format!(
            "{:?}",
            (
                self.0,
                target,
                leaf,
                target_run,
                leaf_run,
                fresh,
                steps,
                targets,
                resources,
                recipes,
                rust_scopes.get(leaf),
            )
        );
        Recipe(Sha256::digest(own.as_bytes()).into())
    }
}

fn job_steps<'a>(
    loaded: &'a Loaded,
    target_run: Option<&'a fastgate_workspace::config::Run>,
    leaf_run: Option<&'a fastgate_workspace::config::Run>,
) -> std::collections::BTreeMap<&'a str, Option<&'a fastgate_workspace::config::Step>> {
    target_run
        .into_iter()
        .chain(leaf_run)
        .flat_map(|run| run.needs.iter().map(String::as_str))
        .map(|name| (name, loaded.config.steps.get(name)))
        .collect()
}

fn encode_or_debug<T: Serialize + std::fmt::Debug>(value: &T) -> Vec<u8> {
    serde_json::to_vec(value).unwrap_or_else(|_| format!("{value:?}").into_bytes())
}

fn job_resources(
    loaded: &Loaded,
    target_run: Option<&fastgate_workspace::config::Run>,
    leaf_run: Option<&fastgate_workspace::config::Run>,
) -> Vec<u8> {
    let names: Vec<String> = target_run
        .into_iter()
        .chain(leaf_run)
        .flat_map(|run| run.resources.iter().cloned())
        .collect();
    let closure: std::collections::BTreeMap<_, _> = loaded
        .resource_closure(&names)
        .into_iter()
        .map(|name| {
            let def = loaded.project.resource.get(&name);
            let has_reads = def.map(|d| d.value.service.has_reads);
            (name, (has_reads, def))
        })
        .collect();
    encode_or_debug(&closure)
}

fn job_recipes<'a>(
    loaded: &'a Loaded,
    leaf: &str,
) -> std::collections::BTreeMap<&'a str, Option<&'a fastgate_workspace::config::Block>> {
    loaded
        .config
        .recipes
        .needed([leaf])
        .into_iter()
        .map(|name| (name, loaded.config.recipes.blocks.get(name)))
        .collect()
}

/// The effective recipe used for admission. It travels only in the worker's anonymous
/// report file, before the worker clears that file to write the result. Nothing derived
/// from credentials goes to argv, the environment or the durable job record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Recipe([u8; 32]);

impl Recipe {
    pub(crate) fn new(
        loaded: &Loaded,
        limits: &Limits,
        rust_scopes: &std::collections::BTreeMap<String, fastgate_workspace::config::RustScope>,
    ) -> Self {
        // Both ends run the same binary. The tree and resolved config use ordered maps.
        let recipe = format!(
            "{:?}",
            (
                &loaded.root,
                &loaded.file,
                &loaded.tree,
                &loaded.config,
                (!loaded.project.resource.is_empty()).then(|| loaded.container_memory()),
                fixed_limits(limits),
                rust_scopes,
            )
        );
        Self(Sha256::digest(recipe.as_bytes()).into())
    }

    /// A recipe for one target worker in `fastgate run`, holding only shared settings and this
    /// check's own config, resources, recipes and Rust scope.
    pub(crate) fn for_job(
        loaded: &Loaded,
        limits: &Limits,
        job: &TargetJob,
        rust_scopes: &std::collections::BTreeMap<String, fastgate_workspace::config::RustScope>,
    ) -> Self {
        SharedRecipe::new(loaded, limits).for_job(loaded, job, rust_scopes)
    }

    pub(crate) fn bind(self, assignment: &impl Serialize) -> io::Result<Self> {
        let mut digest = Sha256::new();
        digest.update(self.0);
        digest.update(serde_json::to_vec(assignment)?);
        Ok(Self(digest.finalize().into()))
    }

    /// A report sealed with this recipe, for a worker to take as its stdout. It also hands the
    /// worker what the tools told this command so far. `name` tells the reports apart where the link
    /// names them.
    pub(crate) fn report(&self, name: &std::ffi::CStr) -> io::Result<Report> {
        let known = crate::languages::answers();
        Report::create(Link::host(), name, &self.0, &known)
    }

    /// In the worker: checks that its stdout holds this recipe's seal, then empties it.
    pub(crate) fn verify_report(&self) -> io::Result<()> {
        fastgate_link::report::verify_stdout(Link::host(), &self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job() -> TargetJob {
        TargetJob {
            selection: vec!["first".into(), "second".into()],
            target: "second".into(),
            part: None,
            builds: BuildFolder::Disk("no budget".into()),
            allowance: fastgate_schedule::run_table::Allowance {
                memory: 1 << 30,
                most: None,
            },
            registration: Registration {
                run: fastgate_base::RunId::new("test").unwrap(),
                seq: 1,
                ledger_root: None,
            },
            coordinator: Coordinator {
                run: fastgate_base::RunId::new("coordinator").unwrap(),
                supervisor: (1, 2),
            },
            run: fastgate_base::RunId::new("leaf").unwrap(),
            threads: 1,
            logs: LogDirectory((5, 8)),
            seen: Seen::default(),
        }
    }

    #[test]
    fn a_leaf_rechecks_the_full_seal_and_must_belong_to_it() {
        let job = job();
        let plan = |target: &str, leaf| WorkerPlan::Target {
            job: Box::new(TargetJob {
                target: target.into(),
                ..job.clone()
            }),
            leaf: Box::new(leaf),
        };
        let current = job.selection.clone();
        for (target, expected) in [("second", true), ("foreign", false)] {
            let plan = plan(target, LeafWork::default());
            assert_eq!(plan.matches_run_selection(&current), expected, "{target}");
        }
        // A job carries no key at all of what its coordinator did not draw or look at.
        let plain = serde_json::to_value(plan("second", LeafWork::default())).unwrap();
        let leaf = &plain["plan"]["leaf"];
        for key in [
            "sample",
            "start",
            "beside",
            "gate_run_began_ms",
            "watch_listing",
        ] {
            let left_out = leaf.is_object() && leaf.get(key).is_none();
            assert!(left_out, "{key}: {plain}");
        }
        let look = serde_json::json!({"snapshot": "a", "folders": {"app": "1"}, "began": [2, 3]});
        let start: Start = serde_json::from_value(look).unwrap();
        let looked_at = LeafWork {
            sample: true,
            start: Some(start.clone()),
            ..LeafWork::default()
        };
        let written = serde_json::to_string(&plan("second", looked_at)).unwrap();
        let decoded: WorkerPlan = serde_json::from_str(&written).unwrap();
        let WorkerPlan::Target { leaf, .. } = &decoded else {
            panic!("{written}");
        };
        assert!(leaf.sample);
        assert_eq!(leaf.start.as_ref(), Some(&start));
        let plan = WorkerPlan::Run {
            targets: current.clone(),
            retryable: false,
            coordinator: None,
            peaks_only: false,
            lane: None,
            borrows: false,
            answered: Answered::default(),
            seen: None,
        };
        let written = serde_json::to_string(&plan).unwrap();
        let decoded: WorkerPlan = serde_json::from_str(&written).unwrap();
        assert!(decoded.matches_run_selection(&current));
        assert!(!decoded.matches_run_selection(&current[..1]));
        assert!(serde_json::from_str::<WorkerPlan>(r#"["first","second"]"#).is_err());
    }

    /// What the run saw is sealed with a target's job, and its worker looks at nothing.
    #[test]
    fn a_target_is_told_what_the_run_saw() {
        let target = |job: TargetJob| WorkerPlan::Target {
            job: Box::new(job),
            leaf: Box::default(),
        };
        let mut seen = Seen::default();
        seen.settled.insert("first".into());
        let told = target(TargetJob {
            seen: seen.clone(),
            ..job()
        });
        let seal = |plan: &WorkerPlan| Recipe([0; 32]).bind(plan).expect("a seal").0;
        assert_ne!(seal(&told), seal(&target(job())));
        let sight = WorkerPlan::sight(Some(&told));
        assert!(matches!(sight, Sight::Told(told) if *told == seen));
        assert!(matches!(WorkerPlan::sight(None), Sight::Save(None)));
    }

    #[test]
    fn one_job_recipe_tracks_only_its_own_parts() {
        use fastgate_workspace::config::{Find, LoadOptions, RustScope, load, test_project};
        use std::collections::BTreeMap;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let write = |rel: &str, text: &str| {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        let load_now = || load(&LoadOptions::files_only(Find::Upward(root.into()))).unwrap();
        let limits = Limits::test_defaults();
        let target_a = TargetJob {
            selection: vec!["a.unit".into(), "b.unit".into()],
            target: "a.unit".into(),
            ..job()
        };

        let db_service = "services:\n  db: { run: [{ run: ['true'], background: true }], ready: ['true'], reads: [] }\n  other: { run: [{ run: ['true'], background: true }], ready: ['true'], reads: [] }\n";
        test_project::write(
            root,
            &[
                ("fastgate.yaml", ""),
                ("resources/store.yaml", db_service),
                (
                    "boundaries/a.yaml",
                    "paths: [a/**]\ncustom:\n  unit: { type: test, run: ['true'], reads: [], recipes: [prep], resources: [store.db] }\n",
                ),
                (
                    "boundaries/b.yaml",
                    "paths: [b/**]\ncustom:\n  unit: { type: test, run: ['true'], reads: [] }\n",
                ),
                (
                    "recipes/prep.yaml",
                    "run: [['true']]\nreads: [seed.txt]\nwrites: [made/a]\n",
                ),
            ],
        );
        write("seed.txt", "ok\n");
        let base_loaded = load_now();
        let scopes_a1 = BTreeMap::from([(
            "a.unit".to_owned(),
            RustScope::Packages(vec!["crate-a".into()]),
        )]);
        let base = Recipe::for_job(&base_loaded, &limits, &target_a, &scopes_a1);
        let mut edited = limits;
        edited.reserve_cpu = fastgate_base::amount::Amount::Count(0);
        edited.reserve_memory = Some(fastgate_base::amount::Amount::Count(0));
        assert_eq!(
            Recipe::for_job(&base_loaded, &edited, &target_a, &scopes_a1),
            base
        );
        edited.memory_floor = fastgate_base::amount::Amount::Count(0);
        assert_ne!(
            Recipe::for_job(&base_loaded, &edited, &target_a, &scopes_a1),
            base
        );
        assert_eq!(
            base,
            SharedRecipe::new(&base_loaded, &limits).for_job(&base_loaded, &target_a, &scopes_a1)
        );

        // Unrelated changes: another check's settings, another check's Rust scope, gate settings,
        // and a rule file all leave a.unit's one-job recipe unchanged.
        let mut other_scope = scopes_a1.clone();
        other_scope.insert(
            "b.unit".to_owned(),
            RustScope::Packages(vec!["crate-b".into()]),
        );
        assert_eq!(
            Recipe::for_job(&base_loaded, &limits, &target_a, &other_scope),
            base
        );
        write(
            ".fastgate/boundaries/b.yaml",
            "paths: [b/**]\ncustom:\n  unit: { type: test, run: ['true'], reads: [], case-limit: 12s }\n",
        );
        write(".fastgate/fastgate.yaml", "gate: { without: [lint] }\n");
        write(
            ".fastgate/rules/own.yaml",
            "layout:\n  why: keep clean\n  level: fail\n  folder: 'a/*/'\n  holds-never: [tmp/]\n",
        );
        let unrelated = load_now();
        assert_eq!(
            Recipe::for_job(&unrelated, &limits, &target_a, &scopes_a1),
            base
        );

        // Own Rust scope change invalidates a.unit's recipe.
        let scopes_a2 = BTreeMap::from([(
            "a.unit".to_owned(),
            RustScope::Packages(vec!["crate-a".into(), "crate-a2".into()]),
        )]);
        assert_ne!(
            Recipe::for_job(&unrelated, &limits, &target_a, &scopes_a2),
            base
        );

        // Own recipe change invalidates a.unit's recipe.
        write(
            ".fastgate/recipes/prep.yaml",
            "run: [['true', 'changed']]\nreads: [seed.txt]\nwrites: [made/a]\n",
        );
        assert_ne!(
            Recipe::for_job(&load_now(), &limits, &target_a, &scopes_a1),
            base
        );
        write(
            ".fastgate/recipes/prep.yaml",
            "run: [['true']]\nreads: [seed.txt]\nwrites: [made/a]\n",
        );

        // Own service command change invalidates a.unit's recipe; another service's does not.
        write(
            ".fastgate/resources/store.yaml",
            "services:\n  db: { run: [{ run: ['true'], background: true }], ready: ['true'], reads: [] }\n  other: { run: [{ run: ['true', 'x'], background: true }], ready: ['true'], reads: [] }\n",
        );
        assert_eq!(
            Recipe::for_job(&load_now(), &limits, &target_a, &scopes_a1),
            base
        );
        write(
            ".fastgate/resources/store.yaml",
            "services:\n  db: { run: [{ run: ['true', 'v2'], background: true }], ready: ['true'], reads: [] }\n  other: { run: [{ run: ['true'], background: true }], ready: ['true'], reads: [] }\n",
        );
        assert_ne!(
            Recipe::for_job(&load_now(), &limits, &target_a, &scopes_a1),
            base
        );
        write(".fastgate/resources/store.yaml", db_service);

        // Own settings change invalidates a.unit's recipe.
        write(
            ".fastgate/boundaries/a.yaml",
            "paths: [a/**]\ncustom:\n  unit: { type: test, run: ['true'], reads: [], recipes: [prep], resources: [store.db], case-limit: 12s }\n",
        );
        assert_ne!(
            Recipe::for_job(&load_now(), &limits, &target_a, &scopes_a1),
            base
        );
    }
}

#[cfg(test)]
mod start_time_tests {
    #[test]
    fn a_coordinator_that_cannot_name_itself_says_so_in_the_queues_words() {
        let diagnostic = super::no_start_time(&std::io::Error::other("unreadable"));
        assert_eq!(
            diagnostic.cause,
            "this process could not be read: unreadable"
        );
        assert_eq!(
            diagnostic.code.id,
            fastgate_diag::codes::queue::MACHINE_UNREADABLE.id
        );
    }
}
