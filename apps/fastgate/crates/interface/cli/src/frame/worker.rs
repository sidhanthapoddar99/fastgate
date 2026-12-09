//! The selected work a supervised worker may replay.

use fastgate_schedule::model::Limits;
use fastgate_schedule::model::Registration;
use fastgate_workspace::config::Loaded;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io;
#[cfg(target_os = "linux")]
use std::os::unix::fs::FileExt;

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
    pub logs: LogDirectory,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Coordinator {
    pub run: fastgate_base::RunId,
    pub supervisor: (u32, u64),
}

#[cfg(target_os = "linux")]
impl Coordinator {
    pub(crate) fn current(run: fastgate_base::RunId) -> fastgate_diag::Result<Self> {
        Ok(Self {
            run,
            supervisor: fastgate_queue::machine::procs::this_process()?,
        })
    }

    pub(crate) fn is_parent(&self) -> bool {
        let (pid, birth) = self.supervisor;
        rustix::process::getppid().is_some_and(|parent| parent.as_raw_nonzero().get() as u32 == pid)
            && fastgate_queue::machine::procs::same_process(pid, birth)
    }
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

    #[cfg(target_os = "linux")]
    pub(crate) fn bind(self, assignment: &impl Serialize) -> io::Result<Self> {
        let mut digest = Sha256::new();
        digest.update(self.0);
        digest.update(serde_json::to_vec(assignment)?);
        Ok(Self(digest.finalize().into()))
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn prepare_report(&self, report: &File) -> io::Result<()> {
        report.write_all_at(&self.0, 0)
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn verify_report(&self) -> io::Result<()> {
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

    #[cfg(not(target_os = "linux"))]
    pub(crate) fn prepare_report(&self, mut report: &File) -> io::Result<()> {
        use std::io::{Seek, Write};
        report.write_all(&self.0)?;
        report.rewind()
    }

    #[cfg(not(target_os = "linux"))]
    pub(crate) fn verify_report(&self) -> io::Result<()> {
        use std::io::{Read, Seek};
        let stdout = io::stdout();
        #[cfg(unix)]
        let handle = {
            use std::os::fd::AsFd;
            stdout.as_fd().try_clone_to_owned()?
        };
        #[cfg(windows)]
        let handle = {
            use std::os::windows::io::AsHandle;
            stdout.as_handle().try_clone_to_owned()?
        };
        let mut report = File::from(handle);
        report.rewind()?;
        let mut expected = [0; 32];
        report.read_exact(&mut expected)?;
        report.set_len(0)?;
        report.rewind()?;
        if self.0 == expected {
            Ok(())
        } else {
            Err(io::Error::other(
                "the execution recipe changed while the job waited",
            ))
        }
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
            logs: LogDirectory::Invocation((5, 8)),
        };
        let current = job.selection.clone();
        for (target, expected) in [("second", true), ("foreign", false)] {
            let plan = WorkerPlan::Target(Box::new(TargetJob {
                target: target.into(),
                ..job.clone()
            }));
            assert_eq!(plan.matches_run_selection(&current), expected, "{target}");
        }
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
