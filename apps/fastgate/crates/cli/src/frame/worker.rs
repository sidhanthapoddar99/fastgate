//! The selected work a supervised worker may replay.

use fastgate_config::Loaded;
use fastgate_queue::model::{Limits, Registration};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WorkerPlan {
    Whole(Vec<String>),
    Scoped(ScopedRun),
    Target(Box<TargetJob>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScopedRun {
    pub targets: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetJob {
    pub selection: Vec<String>,
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
    pub registration: Registration,
    pub invocation: Registration,
    pub logs: LogDirectory,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LogDirectory {
    Private,
    Invocation((u64, u64)),
    GraphJob((u64, u64)),
}

impl WorkerPlan {
    pub fn matches(&self, selected: &[String]) -> bool {
        match self {
            Self::Whole(plan) => plan == selected,
            Self::Scoped(plan) => plan.targets == selected,
            Self::Target(job) => {
                job.selection == selected && selected.iter().any(|name| name == &job.target)
            }
        }
    }

    pub fn target(&self) -> Option<&TargetJob> {
        match self {
            Self::Whole(_) | Self::Scoped(_) => None,
            Self::Target(job) => Some(job),
        }
    }
}

impl TargetJob {
    /// The ordinary checkout's existing selection seal, restricted to this job.
    pub fn input(&self) -> serde_json::Result<String> {
        serde_json::to_string(&(&self.selection, &self.target, &self.part, &self.logs))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobEvidence {
    pub reason: Option<fastgate_run::session::StopReason>,
    pub filter_missed: bool,
    pub cases: Vec<fastgate_timings::CaseRow>,
}

/// The effective recipe used for admission. It travels only in the worker's anonymous
/// report file, before the worker clears that file to write the result. Nothing derived
/// from credentials goes to argv, the environment or the durable job record.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Recipe([u8; 32]);

impl Recipe {
    pub fn new(
        loaded: &Loaded,
        limits: &Limits,
        rust_scopes: &std::collections::BTreeMap<String, fastgate_config::RustScope>,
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

    pub fn prepare_report(&self, report: &File) -> io::Result<()> {
        report.write_all_at(&self.0, 0)
    }

    pub fn verify_report(&self) -> io::Result<()> {
        let stdout = io::stdout();
        let mut expected = [0; 32];
        let read = rustix::io::pread(&stdout, &mut expected, 0)?;
        rustix::fs::ftruncate(stdout, 0)?;
        if read != expected.len() || self.0 != expected {
            return Err(io::Error::other(
                "the execution recipe changed while the job waited",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_leaf_rechecks_the_full_seal_and_must_belong_to_it() {
        let mut job = TargetJob {
            selection: vec!["first".into(), "second".into()],
            target: "second".into(),
            part: None,
            registration: Registration {
                run: fastgate_queue::RunId::new("test").unwrap(),
                seq: 1,
                ledger_root: None,
            },
            invocation: Registration {
                run: fastgate_queue::RunId::new("test").unwrap(),
                seq: 2,
                ledger_root: None,
            },
            logs: LogDirectory::Invocation((5, 8)),
        };
        let current = job.selection.clone();
        assert!(WorkerPlan::Target(Box::new(job)).matches(&current));
        job = TargetJob {
            selection: current.clone(),
            target: "foreign".into(),
            part: None,
            registration: Registration {
                run: fastgate_queue::RunId::new("test").unwrap(),
                seq: 1,
                ledger_root: None,
            },
            invocation: Registration {
                run: fastgate_queue::RunId::new("test").unwrap(),
                seq: 2,
                ledger_root: None,
            },
            logs: LogDirectory::Invocation((5, 8)),
        };
        assert!(!WorkerPlan::Target(Box::new(job)).matches(&current));
        let legacy: WorkerPlan = serde_json::from_str(r#"["first","second"]"#).unwrap();
        assert!(legacy.matches(&current));
        assert!(!legacy.matches(&current[..1]));
    }
}
