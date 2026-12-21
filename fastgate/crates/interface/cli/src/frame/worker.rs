//! The selected work a supervised worker may replay.

use fastgate_base::fs::file::FileId;
use fastgate_link::{Link, report::Report};
use fastgate_run::verdict_cache::Answered;
use fastgate_schedule::model::Limits;
use fastgate_schedule::model::Registration;
use fastgate_workspace::config::Loaded;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io;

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
/// measured by. It is removed when this drops.
pub(super) struct PlanFile(tempfile::TempPath);

impl PlanFile {
    pub(super) fn write(
        lease: &fastgate_queue::Lease,
        plan: &WorkerPlan,
        own_output: &[FileId],
    ) -> io::Result<Self> {
        let (folder, prefix) = lease.handover();
        let file = tempfile::Builder::new()
            .prefix(&prefix)
            .suffix(".plan")
            .tempfile_in(std::path::absolute(folder)?)?;
        let mut writer = io::BufWriter::new(file);
        let own_output = own_output.to_vec();
        serde_json::to_writer(&mut writer, &Handed { plan, own_output })?;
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

/// What the queue charged for database workers. The report and reuse keys retain the full
/// selection, while the shared service budget covers only targets that still need to run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct DatabaseWork {
    pub resources: u64,
    /// Measured runner requirement and the amount kept for processes
    /// after sizing every controller and worker, respectively.
    pub runner: u64,
    pub protected: u64,
    /// Byte charge includes every use of an opt-in part, even when its
    /// count is the same under multiple parents.
    pub pool_bytes: u64,
    /// The complete private batches funded by the root grant, by test leaf.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub copies: std::collections::BTreeMap<String, u32>,
    pub filter: Option<fastgate_run::contract::Filter>,
    pub targets: Vec<String>,
    pub checkers: bool,
}

impl DatabaseWork {
    pub(crate) fn ordinary_slots(&self, cost: u64, total: usize) -> Option<usize> {
        let charged = usize::try_from(self.pool_bytes / cost).ok()?;
        let named = self
            .copies
            .values()
            .try_fold(0usize, |n, count| n.checked_add(*count as usize))?;
        if named > charged || !self.pool_bytes.is_multiple_of(cost) {
            return None;
        }
        total.checked_sub(charged)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "worker", content = "plan", rename_all = "snake_case")]
pub(crate) enum WorkerPlan {
    Gate {
        binding: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        databases: Option<DatabaseWork>,
        /// The test targets the gate settled from their stored passes before it asked the queue.
        #[serde(default, skip_serializing_if = "Answered::is_empty")]
        answered: Answered,
    },
    Native {
        binding: String,
    },
    Run {
        targets: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        databases: Option<DatabaseWork>,
        coordinator: Option<Coordinator>,
        /// The build lane the run's starter took before it asked the queue, or why it took none.
        /// `None` when it was not asked to.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lane: Option<Result<fastgate_run::placement::Lane, String>>,
        /// Which of `targets` the run's starter settled before it asked the queue, so this worker
        /// only reports them, and which it drew for a verification sample.
        #[serde(default, skip_serializing_if = "Answered::is_empty")]
        answered: Answered,
    },
    Target(Box<TargetJob>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TargetJob {
    /// Only this worker can ask its owner to start the bound services.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared: Option<fastgate_link::events::Endpoint>,
    /// The coordinator's result for the common recipe, carried inside the sealed job.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prepared: Option<fastgate_run::session::Prepared>,
    pub selection: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub databases: Option<DatabaseWork>,
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
    pub registration: Registration,
    pub coordinator: Coordinator,
    pub run: fastgate_base::RunId,
    pub threads: u32,
    /// The threads the target's Rust builds may draw on beyond `threads`, as its pool from
    /// [`build_pool`] says. For a group's one build, the threads of every member the coordinator
    /// started with it, because each of them waits for that build. For an output folder's builds,
    /// the threads the folder held when the target started; each build takes those the folder's
    /// ledger shows idle when it begins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_threads: Option<u32>,
    pub builds: BuildFolder,
    pub logs: LogDirectory,
    /// Whether the target runs fresh to verify a matching verified pass, because its coordinator
    /// drew it for a verification sample when it decided reuse for the whole run.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sample: bool,
    /// Pre-run `cargo metadata` answers captured by the coordinator in the invocation folder,
    /// sealed by SHA-256 digest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared_metadata: Option<fastgate_run::verdict_cache::SealedFile>,
    /// Pre-run `before`-snapshots and checkout look captured by the coordinator in the invocation
    /// folder for wave-0 workers, sealed by SHA-256 digest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_handoff: Option<fastgate_run::verdict_cache::SealedFile>,
    /// Digest of the coordinator's starting snapshot of this target, when it took one, so a worker
    /// that uses another target's build stores a pass only if its inputs did not move.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinator_snapshot: Option<String>,
    /// The stamp of each folder of a declared read at the coordinator's starting snapshot, sent
    /// with that snapshot, so a worker whose folders alone moved names them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinator_folders: Option<std::collections::BTreeMap<String, String>>,
    /// When the coordinator took its starting snapshots, as Unix `(secs, nanos)`, and `None` when
    /// it took none. A shared build that is older than its inputs then names the files that
    /// changed later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<(i64, i64)>,
    /// The shared steps this worker runs once for every leaf of the run that needs them, in place
    /// of its leaf, which only names the selection it verifies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps: Option<SharedSteps>,
}

/// The shared steps of a run, which one worker runs in a tree of its own, as a leaf runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SharedSteps {
    /// The steps, in the order they run.
    pub recipe: Vec<String>,
    /// The coordinator's folder the steps leave their files in, for the leaves that need them.
    pub staging: std::path::PathBuf,
    /// Whether the steps check their services afresh, because a leaf that needs them may reuse no
    /// pass.
    pub fresh: bool,
}

/// Where every Cargo build of a run goes, decided once for all of its targets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum BuildFolder {
    /// In this RAM folder, which may take `growth` more bytes of the run's grant.
    Ram {
        path: std::path::PathBuf,
        growth: u64,
    },
    /// In the build lane the run holds.
    Lane(fastgate_run::placement::Lane),
    /// Where Cargo puts them on disk, and why.
    Disk(String),
}

impl BuildFolder {
    /// What the builds' folder leaves of the grant's `memory`: one in RAM takes its growth.
    pub(crate) fn leaves(&self, memory: u64) -> u64 {
        match self {
            Self::Ram { growth, .. } => memory.saturating_sub(*growth),
            Self::Lane(_) | Self::Disk(_) => memory,
        }
    }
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

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum LogDirectory {
    Invocation((u64, u64)),
    GraphJob((u64, u64)),
}

/// The pool a leaf's Rust builds join in a run whose Rust groups that build together are
/// `groups`. A leaf whose steps have finished pools every build by its output folder, whose ledger
/// keeps the threads of a finished target only while another one waits to build. A leaf that runs
/// its own steps first could wait long before it builds, and would keep those threads idle, so it
/// pools only its group's one build, which the group's own lock beside Cargo's outputs keeps to one
/// at a time.
pub(crate) fn build_pool(
    config: &fastgate_workspace::config::Config,
    groups: &[Vec<String>],
    target: &str,
    part: Option<&str>,
    prepared: bool,
) -> Option<fastgate_lang_rust::builds::group::BuildPool> {
    let run = part.unwrap_or(target);
    let steps = |name| {
        config
            .runs
            .get(name)
            .is_none_or(|run| !run.needs.is_empty())
    };
    let meets = prepared || (!steps(target) && !steps(run));
    fastgate_lang_rust::builds::group::pool(config, groups, run, meets)
}

impl TargetJob {
    /// How the run funds this leaf's Rust builds, as its pool says, within the gate memory
    /// `memory`, or `None` when the coordinator gave it no wider width or its leaf joins no pool.
    pub(crate) fn funding(
        &self,
        config: &fastgate_workspace::config::Config,
        memory: Option<u64>,
    ) -> Option<fastgate_lang_rust::jobs::Funding> {
        use fastgate_lang_rust::builds::group::{BuildPool, together};
        use fastgate_lang_rust::jobs::{Funding, Ledgered, funded};
        let threads = self.build_threads?;
        let groups = together(config, &self.selection);
        Some(
            match build_pool(
                config,
                &groups,
                &self.target,
                self.part.as_deref(),
                self.prepared.as_ref().is_some_and(|p| p.failed.is_none()),
            )? {
                BuildPool::Folder(_) => Funding::Folder(Ledgered {
                    member: self.run.as_str().to_owned(),
                    memory,
                }),
                BuildPool::Group(_) => Funding::Group(funded(threads, memory)),
            },
        )
    }
}

impl WorkerPlan {
    pub(crate) fn databases(&self) -> Option<&DatabaseWork> {
        match self {
            Self::Gate { databases, .. } | Self::Run { databases, .. } => databases.as_ref(),
            Self::Target(job) => job.databases.as_ref(),
            Self::Native { .. } => None,
        }
    }

    pub(crate) fn matches_run_selection(&self, selected: &[String]) -> bool {
        match self {
            Self::Gate { .. } | Self::Native { .. } => false,
            Self::Run { targets, .. } => targets == selected,
            Self::Target(job) => {
                job.selection == selected && selected.iter().any(|name| name == &job.target)
            }
        }
    }

    /// What was settled before the queue, for the worker that runs the rest.
    pub(crate) fn answered(&self) -> Answered {
        match self {
            Self::Gate { answered, .. } | Self::Run { answered, .. } => answered.clone(),
            Self::Native { .. } | Self::Target(_) => Answered::default(),
        }
    }

    pub(crate) fn target(&self) -> Option<&TargetJob> {
        match self {
            Self::Gate { .. } | Self::Native { .. } | Self::Run { .. } => None,
            Self::Target(job) => Some(job),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct JobEvidence {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deferred: Option<fastgate_run::verdict_cache::DeferredPass>,
    pub reason: Option<fastgate_run::session::StopReason>,
    pub filter_missed: bool,
    /// The texts of a filter of several that took none of the leaf's cases.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unmatched: Vec<String>,
    pub cases: Vec<fastgate_analytics::timings::CaseRow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale_shared_build: Option<fastgate_run::verdict_cache::StaleSharedBuild>,
    /// What a worker that ran the shared steps left for the leaves that need them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prepared: Option<fastgate_run::session::Prepared>,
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

/// The effective recipe used for admission. It travels only in the worker's anonymous
/// report file, before the worker clears that file to write the result. Nothing derived
/// from credentials goes to argv, the environment or the durable job record.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Recipe([u8; 32]);

impl Recipe {
    pub(crate) fn new(
        loaded: &Loaded,
        limits: &Limits,
        rust_scopes: &std::collections::BTreeMap<String, fastgate_workspace::config::RustScope>,
    ) -> Self {
        // Both ends run the same binary. The tree and resolved config use ordered maps.
        // Include direct shares because a merged share cannot represent both admission caps.
        let recipe = format!(
            "{:?}",
            (
                &loaded.root,
                &loaded.file,
                &loaded.tree,
                &loaded.config,
                loaded.shares(),
                (!loaded.project.resource.is_empty()).then(|| loaded.container_memory()),
                limits,
                rust_scopes,
            )
        );
        Self(Sha256::digest(recipe.as_bytes()).into())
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

    #[test]
    fn a_build_folder_in_ram_takes_its_growth_from_the_grant() {
        let ram = |growth| BuildFolder::Ram {
            path: "ram".into(),
            growth,
        };
        assert_eq!(ram(3).leaves(10), 7);
        assert_eq!(ram(11).leaves(10), 0);
        assert_eq!(BuildFolder::Disk("no RAM".into()).leaves(10), 10);
    }

    /// A Rust leaf pools every build by its output folder, a part as well as a whole target. One
    /// that runs steps first pools only its group's one build, so no finished target's threads
    /// wait for its steps.
    #[test]
    fn a_leaf_after_steps_pools_only_its_groups_build_and_any_other_its_output_folder() {
        use fastgate_lang_rust::builds::group::{BuildPool, output_folder, together};
        let dir = tempfile::tempdir().expect("project");
        let path = dir.path().join("fastgate.toml");
        fastgate_workspace::config::migrate::write_test_project(
            &path,
            r#"
[step.prep]
command = ["true"]
[boundary.fixture]
paths = ['**']
[target.suite]
boundary = 'fixture'
runner = "parts"
parts = ["alpha", "beta"]
[target.alpha]
boundary = 'fixture'
runner = "rust"
packages = ["alpha"]
selection = "opt-in"
[target.beta]
boundary = 'fixture'
runner = "rust"
packages = ["beta"]
selection = "opt-in"
[target.after]
boundary = 'fixture'
runner = "rust"
packages = ["gamma"]
needs = ["prep"]
[target.prepared]
boundary = 'fixture'
runner = "parts"
parts = ["later"]
[target.later]
boundary = 'fixture'
runner = "rust"
packages = ["delta"]
needs = ["prep"]
selection = "opt-in"
"#,
        )
        .expect("config");
        let opts = fastgate_workspace::config::LoadOptions::files_only(
            fastgate_workspace::config::Find::File(path),
        );
        let config = fastgate_workspace::config::load(&opts)
            .expect("loads")
            .config;
        let selected = ["alpha", "beta", "after", "later"].map(String::from);
        let groups = together(&config, &selected);
        let folder = BuildPool::Folder(output_folder(&config.runs["alpha"]).expect("Rust"));
        let folder = Some(folder);
        assert_eq!(build_pool(&config, &groups, "alpha", None, false), folder);
        let part = build_pool(&config, &groups, "suite", Some("alpha"), false);
        assert_eq!(part, folder);
        for (target, part) in [("after", None), ("prepared", Some("later"))] {
            assert_eq!(build_pool(&config, &groups, target, part, true), folder);
            let pool = build_pool(&config, &groups, target, part, false);
            assert!(
                matches!(pool, Some(BuildPool::Group(_))),
                "{target}: {pool:?}"
            );
        }
    }

    #[test]
    fn a_leaf_rechecks_the_full_seal_and_must_belong_to_it() {
        let job = TargetJob {
            shared: Default::default(),
            prepared: None,
            databases: None,
            selection: vec!["first".into(), "second".into()],
            target: "second".into(),
            part: None,
            builds: BuildFolder::Disk("no budget".into()),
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
            build_threads: None,
            logs: LogDirectory::Invocation((5, 8)),
            sample: false,
            shared_metadata: None,
            before_handoff: None,
            coordinator_snapshot: None,
            coordinator_folders: None,
            started_at: None,
            steps: None,
        };
        let current = job.selection.clone();
        for (target, expected) in [("second", true), ("foreign", false)] {
            let plan = WorkerPlan::Target(Box::new(TargetJob {
                target: target.into(),
                ..job.clone()
            }));
            assert_eq!(plan.matches_run_selection(&current), expected, "{target}");
        }
        // A job its coordinator did not draw for a sample carries no `sample` key at all.
        let plain = serde_json::to_value(WorkerPlan::Target(Box::new(job.clone()))).unwrap();
        assert!(
            plain["plan"].is_object() && plain["plan"].get("sample").is_none(),
            "{plain}"
        );
        let sampled = WorkerPlan::Target(Box::new(TargetJob {
            sample: true,
            ..job.clone()
        }));
        let decoded: WorkerPlan =
            serde_json::from_str(&serde_json::to_string(&sampled).unwrap()).unwrap();
        assert!(decoded.target().is_some_and(|job| job.sample));
        let with_digest = WorkerPlan::Target(Box::new(TargetJob {
            coordinator_snapshot: Some("a".repeat(64)),
            coordinator_folders: None,
            ..job.clone()
        }));
        let plain_len = serde_json::to_string(&WorkerPlan::Target(Box::new(job)))
            .unwrap()
            .len();
        let digest_len = serde_json::to_string(&with_digest).unwrap().len();
        assert_eq!(digest_len - plain_len, 90);
        let decoded: WorkerPlan =
            serde_json::from_str(&serde_json::to_string(&with_digest).unwrap()).unwrap();
        assert_eq!(
            decoded
                .target()
                .and_then(|job| job.coordinator_snapshot.as_deref()),
            Some("a".repeat(64).as_str())
        );
        let plan = WorkerPlan::Run {
            databases: None,
            targets: current.clone(),
            coordinator: None,
            lane: None,
            answered: Answered::default(),
        };
        let written = serde_json::to_string(&plan).unwrap();
        let decoded: WorkerPlan = serde_json::from_str(&written).unwrap();
        assert!(decoded.matches_run_selection(&current));
        assert!(!decoded.matches_run_selection(&current[..1]));
        assert!(serde_json::from_str::<WorkerPlan>(r#"["first","second"]"#).is_err());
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
