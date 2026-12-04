use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use super::{BatchReport, postsubmit::AttemptPolicy};

/// The machine's monotonically assigned landing number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Id(pub(super) u64);

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl FromStr for Id {
    type Err = &'static str;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.parse::<u64>()
            .ok()
            .filter(|&value| value > 0 && s.bytes().all(|b| b.is_ascii_digit()))
            .map(Self)
            .ok_or("landing ID must be a positive integer")
    }
}

/// Git names and commits checked at submission. The runner rechecks before acting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub repository: PathBuf,
    pub worktree: PathBuf,
    pub default_branch: String,
    pub branch: String,
    pub base: String,
    pub head: String,
    pub version_args: Vec<String>,
    pub prepare: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub id: Id,
    pub request: Request,
    pub home: PathBuf,
    pub log: PathBuf,
    pub postsubmit_log: PathBuf,
}

impl Job {
    pub fn receipt_path(&self) -> PathBuf {
        self.log.with_extension("json")
    }

    pub(super) fn postsubmit_attempt_log(&self, attempt: u32) -> PathBuf {
        if attempt <= 1 {
            self.postsubmit_log.clone()
        } else {
            self.postsubmit_log
                .with_extension(format!("attempt-{attempt}.log"))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Verdict {
    Landed,
    Red,
    CouldNotRun,
    /// The landing gate passed in prepare mode. The default branch did not move.
    Prepared,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcome {
    pub verdict: Verdict,
    pub new_main: Option<String>,
    #[serde(default)]
    pub previous_main: Option<String>,
    pub gate_ms: u64,
    pub rung_ms: BTreeMap<String, u64>,
    pub reason: Option<String>,
}

impl Outcome {
    pub(super) fn interrupted() -> Self {
        Self {
            verdict: Verdict::CouldNotRun,
            new_main: None,
            previous_main: None,
            gate_ms: 0,
            rung_ms: BTreeMap::new(),
            reason: Some("the landing worker stopped without recording a verdict; check the output and the default branch before retrying".to_owned()),
        }
    }

    pub(super) fn matches(&self, job: &Job) -> bool {
        match self.verdict {
            Verdict::Landed => !job.request.prepare && self.new_main.is_some(),
            Verdict::Prepared => job.request.prepare && self.new_main.is_none(),
            Verdict::Red | Verdict::CouldNotRun => self.new_main.is_none(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receipt {
    pub job: Job,
    pub outcome: Outcome,
    pub log: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub(super) landed_at_ms: Option<u64>,
    pub postsubmit: PostsubmitState,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub(super) postsubmit_policy: Option<AttemptPolicy>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub batch: Option<BatchReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub history_warning: Option<String>,
}

impl Receipt {
    pub(super) fn retry_id(&self) -> Option<Id> {
        match (&self.postsubmit, &self.batch) {
            (PostsubmitState::Retry(result), Some(report))
                if result.verdict == PostsubmitVerdict::CouldNotRun && report.id <= self.job.id =>
            {
                Some(report.id)
            }
            _ => None,
        }
    }

    /// The most recent pre-launch capacity deferral, while the batch is waiting to retry.
    pub fn deferral(&self) -> Option<super::Deferral> {
        matches!(self.postsubmit, PostsubmitState::Retry(_))
            .then(|| self.batch.as_ref()?.deferral)
            .flatten()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", content = "result", rename_all = "kebab-case")]
pub enum PostsubmitState {
    Absent,
    Pending,
    Running(Id),
    /// The last attempt could not run. Its exact group remains scheduled for another attempt.
    Retry(Postsubmit),
    Finished(Postsubmit),
}

impl PostsubmitState {
    pub fn outstanding(&self) -> bool {
        matches!(self, Self::Pending | Self::Running(_))
    }

    pub fn result(&self) -> Option<&Postsubmit> {
        match self {
            Self::Finished(result) | Self::Retry(result) => Some(result),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PostsubmitVerdict {
    Passed,
    Red,
    CouldNotRun,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Postsubmit {
    pub name: String,
    pub verdict: PostsubmitVerdict,
    pub elapsed_ms: u64,
    pub log: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", content = "value", rename_all = "kebab-case")]
pub enum State {
    Queued(Job),
    Running(Job),
    Promoting(Job, Outcome),
    Finished(Box<Receipt>),
}

pub(super) enum Transition {
    Claim,
    Stage(Outcome),
    Finish(Outcome, bool, u64),
    StartPostsubmit(Id, AttemptPolicy),
    Postsubmit(Postsubmit, Option<BatchReport>),
    RetryPostsubmit(Postsubmit, BatchReport),
}

impl State {
    pub fn job(&self) -> &Job {
        match self {
            Self::Queued(job) | Self::Running(job) | Self::Promoting(job, _) => job,
            Self::Finished(receipt) => &receipt.job,
        }
    }

    pub(super) fn transition(&mut self, event: Transition) -> Result<(), &'static str> {
        match (&*self, event) {
            (Self::Queued(job), Transition::Claim) => *self = Self::Running(job.clone()),
            (Self::Running(job), Transition::Stage(outcome))
                if outcome.verdict == Verdict::Landed && outcome.matches(job) =>
            {
                *self = Self::Promoting(job.clone(), outcome);
            }
            (Self::Running(job), Transition::Finish(outcome, postsubmit, finished_at_ms)) => {
                *self = Self::Finished(Box::new(finish(job, outcome, postsubmit, finished_at_ms)?));
            }
            (
                Self::Promoting(job, staged),
                Transition::Finish(outcome, postsubmit, finished_at_ms),
            ) if outcome.verdict != Verdict::Landed || outcome.new_main == staged.new_main => {
                *self = Self::Finished(Box::new(finish(job, outcome, postsubmit, finished_at_ms)?));
            }
            (Self::Finished(receipt), Transition::StartPostsubmit(id, policy))
                if receipt.postsubmit == PostsubmitState::Pending
                    || receipt.retry_id() == Some(id) =>
            {
                let mut receipt = receipt.clone();
                receipt.postsubmit = PostsubmitState::Running(id);
                receipt.postsubmit_policy = Some(policy);
                *self = Self::Finished(receipt);
            }
            (Self::Finished(receipt), Transition::Postsubmit(result, batch)) => {
                *self = Self::Finished(Box::new(after_postsubmit(
                    receipt,
                    PostsubmitState::Finished(result),
                    batch,
                )?));
            }
            (Self::Finished(receipt), Transition::RetryPostsubmit(result, batch))
                if result.verdict == PostsubmitVerdict::CouldNotRun =>
            {
                *self = Self::Finished(Box::new(after_postsubmit(
                    receipt,
                    PostsubmitState::Retry(result),
                    Some(batch),
                )?));
            }
            _ => return Err("the landing was not in the required phase"),
        }
        Ok(())
    }
}

fn finish(
    job: &Job,
    outcome: Outcome,
    postsubmit: bool,
    finished_at_ms: u64,
) -> Result<Receipt, &'static str> {
    if !outcome.matches(job) || (postsubmit && outcome.verdict != Verdict::Landed) {
        return Err("the verdict disagrees with the landing or its postsubmit request");
    }
    Ok(Receipt {
        job: job.clone(),
        log: job.log.clone(),
        landed_at_ms: (outcome.verdict == Verdict::Landed).then_some(finished_at_ms),
        outcome,
        postsubmit: if postsubmit {
            PostsubmitState::Pending
        } else {
            PostsubmitState::Absent
        },
        postsubmit_policy: None,
        batch: None,
        history_warning: None,
    })
}

fn after_postsubmit(
    receipt: &Receipt,
    end: PostsubmitState,
    batch: Option<BatchReport>,
) -> Result<Receipt, &'static str> {
    let matches = match (&receipt.postsubmit, &end, &batch) {
        (PostsubmitState::Pending, PostsubmitState::Finished(result), None) => {
            result.log == receipt.job.postsubmit_log
        }
        (PostsubmitState::Running(id), _, Some(report)) => *id == report.id,
        _ => false,
    };
    if !matches {
        return Err("there is no matching postsubmit job pending for this landing");
    }
    let mut receipt = receipt.clone();
    receipt.postsubmit = end;
    receipt.postsubmit_policy = None;
    receipt.batch = batch;
    Ok(receipt)
}
