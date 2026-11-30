//! The selected work a supervised worker may replay.

use fast_gate_queue::model::Registration;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WorkerPlan {
    Whole(Vec<String>),
    Target(TargetJob),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetJob {
    pub selection: Vec<String>,
    pub target: String,
    pub registration: Registration,
    pub invocation: Registration,
    pub logs: LogDirectory,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LogDirectory {
    Private,
    Invocation((u64, u64)),
}

impl WorkerPlan {
    pub fn matches(&self, selected: &[String]) -> bool {
        match self {
            Self::Whole(plan) => plan == selected,
            Self::Target(job) => {
                job.selection == selected && selected.iter().any(|name| name == &job.target)
            }
        }
    }

    pub fn target(&self) -> Option<&TargetJob> {
        match self {
            Self::Whole(_) => None,
            Self::Target(job) => Some(job),
        }
    }
}

impl TargetJob {
    pub fn needs_packet(&self) -> bool {
        self.selection.len() > 1
    }

    /// The ordinary checkout's existing selection seal, restricted to this job.
    pub fn input(&self) -> serde_json::Result<String> {
        serde_json::to_string(&(&self.selection, &self.target, &self.logs))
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
            registration: Registration {
                run: fast_gate_queue::RunId::new("test").unwrap(),
                seq: 1,
            },
            invocation: Registration {
                run: fast_gate_queue::RunId::new("test").unwrap(),
                seq: 2,
            },
            logs: LogDirectory::Invocation((5, 8)),
        };
        let current = job.selection.clone();
        assert!(WorkerPlan::Target(job).matches(&current));
        job = TargetJob {
            selection: current.clone(),
            target: "foreign".into(),
            registration: Registration {
                run: fast_gate_queue::RunId::new("test").unwrap(),
                seq: 1,
            },
            invocation: Registration {
                run: fast_gate_queue::RunId::new("test").unwrap(),
                seq: 2,
            },
            logs: LogDirectory::Invocation((5, 8)),
        };
        assert!(!WorkerPlan::Target(job).matches(&current));
        let legacy: WorkerPlan = serde_json::from_str(r#"["first","second"]"#).unwrap();
        assert!(legacy.matches(&current));
        assert!(!legacy.matches(&current[..1]));
    }
}
