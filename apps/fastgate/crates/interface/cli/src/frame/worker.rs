//! The selected work a supervised worker may replay.

use fastgate_link::{Link, report::Report};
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
    },
    Native {
        binding: String,
    },
    Run {
        targets: Vec<String>,
        coordinator: Option<Coordinator>,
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
    /// The threads the target's Rust group build may use, when wider than `threads`: every
    /// member of the group the coordinator started with it, because each of them waits for that
    /// one build.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_threads: Option<u32>,
    pub logs: LogDirectory,
    /// Whether the target runs fresh to verify a matching verified pass, because its coordinator
    /// drew it for a verification sample when it decided reuse for the whole run.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sample: bool,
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
    Private,
    Invocation((u64, u64)),
    GraphJob((u64, u64)),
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

    /// A report sealed with this recipe, for a worker to take as its stdout. `name` tells the
    /// reports apart where the link names them.
    pub(crate) fn report(&self, name: &std::ffi::CStr) -> io::Result<Report> {
        Report::create(Link::host(), name, &self.0)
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
    fn a_leaf_rechecks_the_full_seal_and_must_belong_to_it() {
        let job = TargetJob {
            selection: vec!["first".into(), "second".into()],
            target: "second".into(),
            part: None,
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
        let plan = WorkerPlan::Run {
            targets: current.clone(),
            coordinator: None,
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
