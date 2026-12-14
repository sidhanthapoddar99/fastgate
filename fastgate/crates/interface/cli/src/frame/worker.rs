//! The selected work a supervised worker may replay.

use super::spec::Ctx;
use fastgate_link::{Link, report::Report};
use fastgate_run::verdict_cache::Answered;
use fastgate_schedule::model::Limits;
use fastgate_schedule::model::Registration;
use fastgate_workspace::config::Loaded;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "worker", content = "plan", rename_all = "snake_case")]
pub(crate) enum WorkerPlan {
    Gate {
        binding: String,
        /// The test targets the gate settled from their stored passes before it asked the queue.
        #[serde(default, skip_serializing_if = "Answered::is_empty")]
        answered: Answered,
    },
    Native {
        binding: String,
    },
    Run {
        targets: Vec<String>,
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
    pub selection: Vec<String>,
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
    pub shared_metadata: Option<SharedMetadataRef>,
    /// Digest of the coordinator's starting snapshot of this target, when it took one, so a worker
    /// that uses another target's build stores a pass only if its inputs did not move.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinator_snapshot: Option<String>,
    /// When the coordinator took its starting snapshots, as Unix `(secs, nanos)`, and `None` when
    /// it took none. A shared build that is older than its inputs then names the files that
    /// changed later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<(i64, i64)>,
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

/// Reference to a coordinator's pre-run `cargo metadata` answers in the run's invocation folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SharedMetadataRef {
    pub file: String,
    pub sha256: String,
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
/// `groups`. A whole target that runs after no steps logs to the coordinator's own folder, where
/// the ledger of its output folder's funded builds sits, so it pools every build by that folder. A
/// part or a target after steps logs to a folder of its own, so it pools only its group's one
/// build, which the group's own lock beside Cargo's outputs keeps to one at a time.
pub(crate) fn build_pool(
    config: &fastgate_workspace::config::Config,
    groups: &[Vec<String>],
    target: &str,
    part: Option<&str>,
) -> Option<fastgate_lang_rust::builds::group::BuildPool> {
    let meets = part.is_none()
        && config
            .runs
            .get(target)
            .is_some_and(|run| run.needs.is_empty());
    fastgate_lang_rust::builds::group::pool(config, groups, part.unwrap_or(target), meets)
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
            match build_pool(config, &groups, &self.target, self.part.as_deref())? {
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
    pub reason: Option<fastgate_run::session::StopReason>,
    pub filter_missed: bool,
    pub cases: Vec<fastgate_analytics::timings::CaseRow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale_shared_build: Option<fastgate_run::verdict_cache::StaleSharedBuild>,
}

/// In a worker, before it checks a seal or writes: takes over what Cargo said to the command so
/// far, which its stdout holds from the offset `start` on.
pub(crate) fn receive_known(ctx: &Ctx, start: usize) {
    if ctx.run_worker.is_some()
        && let Some(handed) = fastgate_link::report::handed()
        && let Some(known) = handed.get(start..)
    {
        fastgate_lang_rust::cargo::receive(known);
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
    /// worker what Cargo said to this command so far. `name` tells the reports apart where the link
    /// names them.
    pub(crate) fn report(&self, name: &std::ffi::CStr) -> io::Result<Report> {
        let known = fastgate_lang_rust::cargo::answers();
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

    /// A whole Rust target pools every build by its output folder, because its funded builds wait
    /// for each other in the run's own folder. A part and a target after steps log to folders of
    /// their own, where no other target's build waits, so they pool only their group's one build.
    #[test]
    fn only_a_whole_target_after_no_steps_pools_its_builds_by_output_folder() {
        use fastgate_lang_rust::builds::group::{BuildPool, output_folder, together};
        let dir = tempfile::tempdir().expect("project");
        let path = dir.path().join("fastgate.toml");
        std::fs::write(
            &path,
            r#"
[step.prep]
command = ["true"]
[target.suite]
runner = "parts"
parts = ["alpha", "beta"]
[target.alpha]
runner = "rust"
packages = ["alpha"]
selection = "opt-in"
[target.beta]
runner = "rust"
packages = ["beta"]
selection = "opt-in"
[target.after]
runner = "rust"
packages = ["gamma"]
needs = ["prep"]
"#,
        )
        .expect("config");
        let opts = fastgate_workspace::config::LoadOptions::files_only(
            fastgate_workspace::config::Find::File(path),
        );
        let config = fastgate_workspace::config::load(&opts)
            .expect("loads")
            .config;
        let groups = together(&config, &["alpha".into(), "beta".into(), "after".into()]);
        let folder = BuildPool::Folder(output_folder(&config.runs["alpha"]).expect("Rust"));
        assert_eq!(build_pool(&config, &groups, "alpha", None), Some(folder));
        assert_eq!(
            build_pool(&config, &groups, "suite", Some("alpha")),
            Some(BuildPool::Group(0)),
            "a part pools only its group's build"
        );
        assert_eq!(
            build_pool(&config, &groups, "after", None),
            None,
            "a target after steps is in no group here"
        );
    }

    #[test]
    fn a_leaf_rechecks_the_full_seal_and_must_belong_to_it() {
        let job = TargetJob {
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
            coordinator_snapshot: None,
            started_at: None,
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

#[cfg(all(test, target_os = "linux"))]
mod start_time_tests {
    #[test]
    fn a_coordinator_that_cannot_name_itself_says_so_in_the_queues_words() {
        let diagnostic = super::no_start_time(&std::io::Error::other("unreadable"));
        assert_eq!(
            diagnostic.cause,
            "/proc/self/stat could not be read: no start time"
        );
        assert_eq!(
            diagnostic.code.id,
            fastgate_diag::codes::queue::MACHINE_UNREADABLE.id
        );
    }
}
