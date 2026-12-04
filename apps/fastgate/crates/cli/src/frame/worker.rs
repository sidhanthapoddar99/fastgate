//! The selected work a supervised worker may replay.

mod staging;
pub use staging::Assignment as StagingJob;

use fastgate_config::Loaded;
use fastgate_queue::model::{Limits, Registration};
use fastgate_run::contract::RustCaseMode;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;

pub(crate) const REPORT_PLAN: &str = "report";
const REPORT_PLAN_OFFSET: u64 = 33;
const REPORT_PLAN_LIMIT: usize = 32 << 20;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WorkerPlan {
    Whole(Vec<String>),
    Target(Box<TargetJob>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetJob {
    pub selection: Vec<String>,
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staging: Option<Box<StagingJob>>,
    pub registration: Registration,
    pub invocation: Registration,
    pub logs: LogDirectory,
    #[serde(default)]
    pub record_result: bool,
    #[serde(default)]
    pub record_tree: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree_sample: Option<crate::commands::worktree_cache::Sampled>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<crate::commands::run::per_file::Assignment>,
    #[serde(default)]
    pub cache_artifacts: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record_rust_cases: Option<RustCaseMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subset: Option<fastgate_run::contract::CaseSubset>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LogDirectory {
    Private,
    Invocation((u64, u64)),
    GraphJob((u64, u64)),
}

impl WorkerPlan {
    /// Large case inventories travel on the private descriptor after the recipe and approval byte.
    pub(crate) fn write_report_plan(&self, report: &File) -> io::Result<()> {
        let mut bytes = super::emit::Bounded::new(REPORT_PLAN_LIMIT);
        serde_json::to_writer(&mut bytes, self).map_err(io::Error::other)?;
        report.write_all_at(bytes.finish()?.as_bytes(), REPORT_PLAN_OFFSET)
    }

    pub(crate) fn read_report_plan() -> io::Result<Self> {
        let report = File::from(rustix::io::dup(io::stdout())?);
        Self::plan_from_file(&report)
    }

    fn plan_from_file(report: &File) -> io::Result<Self> {
        let meta = report.metadata()?;
        let len = meta
            .len()
            .checked_sub(REPORT_PLAN_OFFSET)
            .and_then(|bytes| usize::try_from(bytes).ok())
            .filter(|&len| meta.is_file() && (1..REPORT_PLAN_LIMIT).contains(&len))
            .ok_or_else(|| io::Error::other("the worker report has no bounded plan"))?;
        let mut bytes = vec![0; len];
        report.read_exact_at(&mut bytes, REPORT_PLAN_OFFSET)?;
        let plan: Self = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        if plan.target().is_none() {
            return Err(io::Error::other("the worker report has no target job"));
        }
        Ok(plan)
    }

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
    /// The ordinary checkout's existing selection seal, restricted to this job.
    pub fn input(&self) -> serde_json::Result<String> {
        let input = serde_json::to_vec(&(
            &self.selection,
            &self.target,
            &self.part,
            &self.staging,
            &self.logs,
            self.record_result,
            self.record_tree,
            self.tree_sample,
            &self.files,
            self.cache_artifacts,
            self.record_rust_cases,
            &self.subset,
        ))?;
        Ok(fastgate_tree::Digest::of(&input).hex())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobEvidence {
    pub reason: Option<fastgate_run::session::StopReason>,
    pub filter_missed: bool,
    pub cases: Vec<fastgate_timings::CaseRow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache: Option<Result<Vec<fastgate_observe::ordinary::InputStamp>, CacheRefusal>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<fastgate_observe::ordinary::InputStamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_subset: Option<fastgate_run::contract::CaseSubset>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subset_cases: Vec<(fastgate_run::CaseId, fastgate_run::verdict::CaseStatus)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub file_failures: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CacheRefusal {
    pub why: String,
    pub incomplete: bool,
}

/// Narrow evidence from this exact retired job. This travels only on the anonymous descriptor.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TreeEvidence {
    pub identity: fastgate_observe::RunIdentity,
    pub logs: Result<Vec<fastgate_observe::QuestionLog>, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<FileTreeEvidence>,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FileTreeEvidence<
    File = String,
    Logs = Result<Vec<fastgate_observe::QuestionLog>, String>,
> {
    pub file: File,
    pub status: fastgate_run::CaseStatus,
    pub retry_free: bool,
    pub logs: Logs,
}

/// Closed Rust observations from the exact judged job, sent only on its anonymous descriptor.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RustTreeEvidence {
    pub identity: fastgate_observe::RunIdentity,
    pub inventory: Vec<fastgate_run::CaseId>,
    pub evidence: Box<fastgate_run::contract::RustCaseEvidence>,
    pub scratch: fastgate_run::folder::ScratchIdentity,
    #[serde(skip)]
    pub retained: Option<fastgate_run::folder::Scratch>,
    #[serde(skip)]
    pub retained_producer: Option<fastgate_run::folder::RustProducerLease>,
}

impl RustTreeEvidence {
    pub(crate) const LANE: &str = "rust_cases";

    /// The parent already verified that this exact worker's scope retired.
    pub(crate) fn bind_retired(
        mut self,
        root: &std::path::Path,
        run: &str,
        target: &str,
    ) -> Option<Self> {
        if self.identity.run_id != run
            || self.identity.target != target
            || self.identity.lane != Self::LANE
            || !self.evidence.valid_mode()
        {
            return None;
        }
        match self.evidence.mode {
            RustCaseMode::TracedProducer => {
                self.retained_producer = Some(
                    fastgate_run::folder::RustProducerLease::receive_retired(
                        root,
                        target,
                        self.evidence.producer_directory.as_ref()?,
                    )
                    .ok()?,
                );
            }
            RustCaseMode::RetiredExecutables => {}
        }
        self.retained =
            Some(fastgate_run::folder::Scratch::receive_retired(run, self.scratch).ok()?);
        Some(self)
    }
}

/// The effective recipe used for admission. It travels only in the worker's anonymous
/// report file, before the worker clears that file to write the result. Nothing derived
/// from credentials goes to argv, the environment or the durable job record.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Recipe([u8; 32]);

impl Recipe {
    pub fn new(loaded: &Loaded, limits: &Limits) -> Self {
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
            )
        );
        Self(Sha256::digest(recipe.as_bytes()).into())
    }

    pub fn prepare_report(&self, report: &File) -> io::Result<()> {
        report.write_all_at(&self.0, 0)?;
        report.write_all_at(&[0], self.0.len() as u64)
    }

    /// Authorize omissions only after the coordinator begins their exact marked attempt.
    pub fn approve_subset(&self, report: &File) -> io::Result<()> {
        report.write_all_at(&[1], self.0.len() as u64)
    }

    pub fn verify_report(&self) -> io::Result<bool> {
        let stdout = io::stdout();
        let mut expected = [0; REPORT_PLAN_OFFSET as usize];
        let read = rustix::io::pread(&stdout, &mut expected, 0)?;
        rustix::fs::ftruncate(stdout, 0)?;
        if read != expected.len() || self.0 != expected[..32] || expected[32] > 1 {
            return Err(io::Error::other(
                "the execution recipe changed while the job waited",
            ));
        }
        Ok(expected[32] == 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target_job() -> TargetJob {
        TargetJob {
            selection: vec!["first".into(), "second".into()],
            target: "second".into(),
            part: None,
            staging: None,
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
            record_result: false,
            record_tree: false,
            record_rust_cases: None,
            subset: None,
            tree_sample: None,
            files: None,
            cache_artifacts: false,
        }
    }

    #[test]
    fn a_leaf_rechecks_the_full_seal_and_must_belong_to_it() {
        let mut job = target_job();
        let current = job.selection.clone();
        assert!(WorkerPlan::Target(Box::new(job.clone())).matches(&current));
        job.target = "foreign".into();
        assert!(!WorkerPlan::Target(Box::new(job)).matches(&current));
        let legacy: WorkerPlan = serde_json::from_str(r#"["first","second"]"#).unwrap();
        assert!(legacy.matches(&current));
        assert!(!legacy.matches(&current[..1]));
    }

    #[test]
    fn a_large_worker_plan_round_trips_without_changing_the_recipe_or_approval() {
        let report = File::from(
            rustix::fs::memfd_create(c"fastgate-plan-test", rustix::fs::MemfdFlags::CLOEXEC)
                .unwrap(),
        );
        let recipe = Recipe([42; 32]);
        recipe.prepare_report(&report).unwrap();
        assert!(WorkerPlan::plan_from_file(&report).is_err());
        let mut job = target_job();
        let inventory: Vec<_> = (0..3_700)
            .map(|i| fastgate_run::CaseId(format!("test-binary {i} {}", "case".repeat(24))))
            .collect();
        job.subset = Some(
            fastgate_run::contract::CaseSubset::new(inventory.clone(), vec![inventory[0].clone()])
                .unwrap(),
        );
        let earlier = job.input().unwrap();
        job.registration.seq += 1;
        assert_eq!(job.input().unwrap(), earlier);
        WorkerPlan::Target(Box::new(job))
            .write_report_plan(&report)
            .unwrap();
        recipe.approve_subset(&report).unwrap();
        assert!(report.metadata().unwrap().len() > 128 * 1024);
        let mut prefix = [0; REPORT_PLAN_OFFSET as usize];
        report.read_exact_at(&mut prefix, 0).unwrap();
        assert_eq!(&prefix[..32], &recipe.0);
        assert_eq!(prefix[32], 1);
        let plan = WorkerPlan::plan_from_file(&report).unwrap();
        let mut read = plan.target().unwrap().clone();
        assert_eq!(read.input().unwrap(), earlier);
        read.subset = None;
        assert_ne!(read.input().unwrap(), earlier);

        report.set_len(REPORT_PLAN_OFFSET + 4).unwrap();
        assert!(WorkerPlan::plan_from_file(&report).is_err());
        report
            .set_len(REPORT_PLAN_OFFSET + REPORT_PLAN_LIMIT as u64)
            .unwrap();
        assert!(WorkerPlan::plan_from_file(&report).is_err());
    }
}
