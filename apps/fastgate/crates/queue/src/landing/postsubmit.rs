use super::{Id, disk, ledger::Ledger, record::Transition};
use super::{LandingQueue, Postsubmit, PostsubmitState, PostsubmitVerdict, Receipt, State};
use crate::model::now_ms;
use fastgate_diag::Result;
use fastgate_home::flock::FileLock;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::Duration;

mod policy;
pub(super) use policy::AttemptPolicy;
use policy::Completion;
pub use policy::Deferral;

/// Durable attribution for every landing included in one postsubmit batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchReport {
    pub id: Id,
    #[serde(default = "first_attempt")]
    pub attempt: u32,
    pub checked_main: String,
    pub culprit: Option<Id>,
    pub reverted_main: Option<String>,
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub deferral: Option<Deferral>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    policy: Option<AttemptPolicy>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostsubmitBatch {
    pub id: Id,
    pub attempt: u32,
    pub repository: PathBuf,
    pub checked_main: String,
    pub receipts: Vec<Receipt>,
    pub log: PathBuf,
}

impl PostsubmitBatch {
    /// The selected batch receives ordinary worker priority for this attempt.
    pub fn is_protected(&self) -> bool {
        self.claimed_policy()
            .is_some_and(AttemptPolicy::is_protected)
    }

    fn claimed_policy(&self) -> Option<AttemptPolicy> {
        self.receipts.first()?.postsubmit_policy
    }

    /// A pre-launch retry reuses the log for its unspent attempt number.
    pub fn repeats_probe(&self) -> bool {
        self.receipts
            .first()
            .and_then(|receipt| receipt.batch.as_ref())
            .is_some_and(|report| report.attempt == self.attempt && report.deferral.is_some())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchResult {
    pub checked_main: String,
    pub verdict: PostsubmitVerdict,
    pub elapsed_ms: u64,
    pub culprit: Option<Id>,
    pub reverted_main: Option<String>,
    pub reason: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum PostsubmitNext {
    Ready(PostsubmitBatch),
    Wait(Duration),
    Empty,
}

fn first_attempt() -> u32 {
    1
}

impl LandingQueue {
    /// The single batch worker runs separately from the landing worker. Holding this lock does
    /// not prevent a newly gated commit from landing while a postsubmit check runs.
    pub fn postsubmit_worker(&self) -> Result<PostsubmitWorker<'_>> {
        let lock = disk::lock(&self.root.join("postsubmit-worker.lock"))?;
        let worker = PostsubmitWorker {
            queue: self,
            _lock: lock,
        };
        worker.recover()?;
        Ok(worker)
    }
}

pub struct PostsubmitWorker<'a> {
    queue: &'a LandingQueue,
    _lock: FileLock,
}

impl PostsubmitWorker<'_> {
    /// Claims the next batch without a minimum interval between attempts.
    pub fn next(&self) -> Result<Option<PostsubmitBatch>> {
        match self.next_after(Duration::ZERO, now_ms())? {
            PostsubmitNext::Ready(batch) => Ok(Some(batch)),
            PostsubmitNext::Wait(_) | PostsubmitNext::Empty => Ok(None),
        }
    }

    /// Claims the next exact batch, or gives the time left before the next attempt can start.
    pub fn next_after(&self, window: Duration, now_ms: u64) -> Result<PostsubmitNext> {
        let _admission = self.queue.admission()?;
        let mut ledger = self.queue.read()?;
        if active_id(self.queue, &ledger)?.is_some() {
            return Err(self
                .queue
                .error("finish the current postsubmit batch before claiming another"));
        }
        let Some((first, selection)) = finished(&ledger)
            .find_map(|receipt| Some((receipt, Selection::from_receipt(receipt)?)))
        else {
            return Ok(PostsubmitNext::Empty);
        };
        let wait = ledger
            .postsubmit_wait(now_ms, window)
            .max(probe_wait(first, now_ms));
        if !wait.is_zero() {
            return Ok(PostsubmitNext::Wait(wait));
        }
        let members = finished(&ledger).filter(|receipt| selection.includes(receipt));
        let policy = AttemptPolicy::claim(first, members, now_ms);
        for state in &mut ledger.states {
            if let State::Finished(receipt) = state
                && selection.includes(receipt)
            {
                state
                    .transition(Transition::StartPostsubmit(selection.id(), policy))
                    .map_err(|why| self.queue.error(why))?;
            }
        }
        let batch = claimed(self.queue, &ledger, selection.id())?;
        self.queue.save(&ledger)?;
        Ok(PostsubmitNext::Ready(batch))
    }

    /// The caller supplies the verdict for the pinned commit. A caller changing the default
    /// branch during attribution obtains the landing worker fence before the Git write.
    pub fn finish(&self, batch: &PostsubmitBatch, result: BatchResult) -> Result<Vec<Receipt>> {
        self.finish_at(batch, result, now_ms())
    }

    pub fn finish_at(
        &self,
        batch: &PostsubmitBatch,
        result: BatchResult,
        now_ms: u64,
    ) -> Result<Vec<Receipt>> {
        self.complete(batch, result, Completion::Finished, now_ms)
    }

    /// A permanent capability refusal before the batch could start spends no window.
    pub fn refuse(
        &self,
        batch: &PostsubmitBatch,
        elapsed_ms: u64,
        reason: String,
    ) -> Result<Vec<Receipt>> {
        self.complete(
            batch,
            interrupted(batch, elapsed_ms, reason),
            Completion::Refused,
            now_ms(),
        )
    }

    /// Keep the same batch pending after a confirmed scheduler preemption, with its last verdict visible.
    pub fn preempted(
        &self,
        batch: &PostsubmitBatch,
        elapsed_ms: u64,
        reason: String,
    ) -> Result<Vec<Receipt>> {
        self.preempted_at(batch, elapsed_ms, reason, now_ms())
    }

    pub fn preempted_at(
        &self,
        batch: &PostsubmitBatch,
        elapsed_ms: u64,
        reason: String,
        now_ms: u64,
    ) -> Result<Vec<Receipt>> {
        self.complete(
            batch,
            interrupted(batch, elapsed_ms, reason),
            Completion::Preempted,
            now_ms,
        )
    }

    /// Persist a failed pre-launch admission without charging it as a payload start.
    pub fn defer(
        &self,
        batch: &PostsubmitBatch,
        elapsed_ms: u64,
        reason: String,
        recheck: Duration,
        spent_window: bool,
    ) -> Result<Vec<Receipt>> {
        self.defer_at(batch, elapsed_ms, reason, recheck, spent_window, now_ms())
    }

    fn defer_at(
        &self,
        batch: &PostsubmitBatch,
        elapsed_ms: u64,
        reason: String,
        recheck: Duration,
        spent_window: bool,
        now_ms: u64,
    ) -> Result<Vec<Receipt>> {
        let since_ms = batch
            .receipts
            .first()
            .and_then(|receipt| receipt.batch.as_ref())
            .and_then(|report| report.deferral)
            .map_or(now_ms, |timing| timing.since_ms);
        let delay_ms = u64::try_from(recheck.as_millis()).unwrap_or(u64::MAX);
        let timing = Deferral {
            since_ms,
            next_probe_ms: now_ms.saturating_add(delay_ms),
            spent_window,
        };
        let end = Completion::Deferred(timing);
        self.complete(batch, interrupted(batch, elapsed_ms, reason), end, now_ms)
    }

    fn complete(
        &self,
        batch: &PostsubmitBatch,
        result: BatchResult,
        end: Completion,
        now_ms: u64,
    ) -> Result<Vec<Receipt>> {
        let _admission = self.queue.admission()?;
        let mut ledger = self.queue.read()?;
        let actual = claimed(self.queue, &ledger, batch.id)?;
        if &actual != batch || !matches_evidence(&actual, &result) {
            return Err(self
                .queue
                .error("postsubmit evidence does not match the claimed batch"));
        }
        self.finish_owned(&mut ledger, &actual, result, end, now_ms)
    }

    fn recover(&self) -> Result<()> {
        let _admission = self.queue.admission()?;
        let mut ledger = self.queue.read()?;
        let Some(id) = active_id(self.queue, &ledger)? else {
            return Ok(());
        };
        let batch = claimed(self.queue, &ledger, id)?;
        let result = interrupted(
            &batch,
            0,
            "the postsubmit worker stopped before publishing a verdict".to_owned(),
        );
        self.finish_owned(&mut ledger, &batch, result, Completion::Finished, now_ms())?;
        Ok(())
    }

    fn finish_owned(
        &self,
        ledger: &mut Ledger,
        batch: &PostsubmitBatch,
        result: BatchResult,
        end: Completion,
        now_ms: u64,
    ) -> Result<Vec<Receipt>> {
        let report = BatchReport {
            id: batch.id,
            attempt: batch.attempt,
            checked_main: result.checked_main,
            culprit: result.culprit,
            reverted_main: result.reverted_main,
            reason: result.reason,
            deferral: match end {
                Completion::Deferred(timing) => Some(timing),
                _ => None,
            },
            policy: batch.claimed_policy().map(|policy| policy.record(end)),
        };
        let postsubmit = Postsubmit {
            name: "postsubmit".to_owned(),
            verdict: result.verdict,
            elapsed_ms: result.elapsed_ms,
            log: batch.log.clone(),
        };
        let receipts = self.apply_receipts(ledger, batch, postsubmit, report, end)?;
        if result.verdict == PostsubmitVerdict::Passed {
            ledger
                .pushable
                .insert(batch.repository.clone(), batch.checked_main.clone());
        }
        // Admission may have waited beyond the window. Use retirement as the conservative fence.
        if end.spends_window() {
            ledger.mark_postsubmit(now_ms);
        }
        self.queue.save_and_trim(ledger)?;
        Ok(receipts)
    }

    fn apply_receipts(
        &self,
        ledger: &mut Ledger,
        batch: &PostsubmitBatch,
        postsubmit: Postsubmit,
        report: BatchReport,
        end: Completion,
    ) -> Result<Vec<Receipt>> {
        let mut receipts = Vec::with_capacity(batch.receipts.len());
        for member in &batch.receipts {
            let position = ledger
                .position(member.job.id)
                .map_err(|why| self.queue.error(why))?;
            let state = &mut ledger.states[position];
            let transition = match end {
                Completion::Finished | Completion::Refused => {
                    Transition::Postsubmit(postsubmit.clone(), Some(report.clone()))
                }
                Completion::Preempted | Completion::Deferred(_) => {
                    Transition::RetryPostsubmit(postsubmit.clone(), report.clone())
                }
            };
            state
                .transition(transition)
                .map_err(|why| self.queue.error(why))?;
            let State::Finished(receipt) = state else {
                return Err(self.queue.error("a postsubmit receipt is missing"));
            };
            self.queue.archive(receipt)?;
            receipts.push(receipt.as_ref().clone());
        }
        Ok(receipts)
    }
}

enum Selection {
    Fresh { id: Id, repository: PathBuf },
    Retry(Id),
}

impl Selection {
    fn from_receipt(receipt: &Receipt) -> Option<Self> {
        if receipt.postsubmit == PostsubmitState::Pending {
            Some(Self::Fresh {
                id: receipt.job.id,
                repository: receipt.job.request.repository.clone(),
            })
        } else {
            receipt.retry_id().map(Self::Retry)
        }
    }

    fn id(&self) -> Id {
        match self {
            Self::Fresh { id, .. } | Self::Retry(id) => *id,
        }
    }

    fn includes(&self, receipt: &Receipt) -> bool {
        match self {
            Self::Fresh { repository, .. } => {
                receipt.postsubmit == PostsubmitState::Pending
                    && receipt.job.request.repository == *repository
            }
            Self::Retry(id) => receipt.retry_id() == Some(*id),
        }
    }
}

fn finished(ledger: &Ledger) -> impl Iterator<Item = &Receipt> {
    ledger.states.iter().filter_map(|state| match state {
        State::Finished(receipt) => Some(receipt.as_ref()),
        _ => None,
    })
}

fn probe_wait(receipt: &Receipt, now_ms: u64) -> Duration {
    receipt.deferral().map_or(Duration::ZERO, |timing| {
        Duration::from_millis(timing.next_probe_ms.saturating_sub(now_ms))
    })
}

fn active_id(queue: &LandingQueue, ledger: &Ledger) -> Result<Option<Id>> {
    let mut running = finished(ledger).filter_map(|receipt| match receipt.postsubmit {
        PostsubmitState::Running(id) => Some(id),
        _ => None,
    });
    let id = running.next();
    if running.any(|other| Some(other) != id) {
        return Err(queue.error("more than one postsubmit batch is running in the journal"));
    }
    Ok(id)
}

fn claimed(queue: &LandingQueue, ledger: &Ledger, id: Id) -> Result<PostsubmitBatch> {
    let receipts = finished(ledger)
        .filter(|receipt| receipt.postsubmit == PostsubmitState::Running(id))
        .cloned()
        .collect::<Vec<_>>();
    let last = receipts
        .last()
        .ok_or_else(|| queue.error("the postsubmit batch was not running"))?;
    if receipts[0].job.id != id
        || receipts.iter().any(|r| {
            r.job.request.repository != last.job.request.repository
                || r.postsubmit_policy != last.postsubmit_policy
        })
    {
        return Err(queue.error("the postsubmit batch contains the wrong landings"));
    }
    let checked_main = last
        .outcome
        .new_main
        .clone()
        .ok_or_else(|| queue.error("the postsubmit batch has no landed commit"))?;
    let attempt = next_attempt(queue, id, &checked_main, &receipts)?;
    Ok(PostsubmitBatch {
        id,
        attempt,
        repository: last.job.request.repository.clone(),
        checked_main,
        log: last.job.postsubmit_attempt_log(attempt),
        receipts,
    })
}

fn next_attempt(
    queue: &LandingQueue,
    id: Id,
    checked_main: &str,
    receipts: &[Receipt],
) -> Result<u32> {
    let prior = receipts.first().and_then(|receipt| receipt.batch.as_ref());
    if receipts.iter().any(|r| r.batch.as_ref() != prior)
        || prior.is_some_and(|report| report.id != id || report.checked_main != checked_main)
    {
        return Err(queue.error("the postsubmit retry differs from the interrupted batch"));
    }
    prior
        .map_or(Some(1), |report| {
            // No payload ran. Reuse the probe log on the next capacity check.
            if report.deferral.is_some_and(|timing| !timing.spent_window) {
                Some(report.attempt)
            } else {
                report.attempt.checked_add(1)
            }
        })
        .ok_or_else(|| queue.error("the postsubmit attempt counter is exhausted"))
}

fn interrupted(batch: &PostsubmitBatch, elapsed_ms: u64, reason: String) -> BatchResult {
    BatchResult {
        checked_main: batch.checked_main.clone(),
        verdict: PostsubmitVerdict::CouldNotRun,
        elapsed_ms,
        culprit: None,
        reverted_main: None,
        reason: Some(reason),
    }
}

fn matches_evidence(batch: &PostsubmitBatch, result: &BatchResult) -> bool {
    if batch.checked_main != result.checked_main {
        return false;
    }
    match (result.verdict, result.culprit, &result.reverted_main) {
        (_, None, None) => true,
        (PostsubmitVerdict::Red, Some(id), _) => batch.receipts.iter().any(|r| r.job.id == id),
        _ => false,
    }
}

#[cfg(test)]
mod tests;
