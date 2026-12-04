//! Machine-wide FIFO for moving default branches. Admission and the worker have separate locks:
//! checking a new request never waits for the running landing's gate.

mod disk;
mod ledger;
mod postsubmit;
mod record;

use crate::store::{Store, io as fault, make_dir};
use disk::{ENTRY_BYTES, JOURNAL_BYTES};
use fastgate_diag::{Diagnostic, Result};
use fastgate_home::{Area, Home, flock::FileLock};
use ledger::{LIVE_LIMIT, Ledger};
use record::Transition;
use std::path::{Path, PathBuf};

pub use postsubmit::{
    BatchReport, BatchResult, Deferral, PostsubmitBatch, PostsubmitNext, PostsubmitWorker,
};
pub use record::{
    Id, Job, Outcome, Postsubmit, PostsubmitState, PostsubmitVerdict, Receipt, Request, State,
    Verdict,
};

const DIRECTORY: &str = "landings-v1";

/// One machine queue, with new requests retaining their output in the selected fastgate home.
#[derive(Debug)]
pub struct LandingQueue {
    root: PathBuf,
    logs: PathBuf,
    home: PathBuf,
}

impl LandingQueue {
    pub fn open(home: &Home) -> Result<Self> {
        let machine = Store::open(home)?;
        Self::at(
            machine.shared_root().join(DIRECTORY),
            home.path(Area::Queue).join(DIRECTORY),
            home.root().to_path_buf(),
        )
    }

    fn at(root: PathBuf, logs: PathBuf, home: PathBuf) -> Result<Self> {
        make_dir(&root)?;
        make_dir(&logs)?;
        Ok(Self { root, logs, home })
    }

    /// Build and check the request while the FIFO is fixed. A failed preflight leaves it alone.
    pub fn submit(&self, preflight: impl FnOnce(&[Job]) -> Result<Request>) -> Result<Job> {
        let _admission = self.admission()?;
        let mut ledger = self.read()?;
        if ledger.live_count() >= LIVE_LIMIT {
            return Err(self.error("too many landings or postsubmit jobs are outstanding"));
        }
        let request = preflight(&ledger.ahead())?;
        let next = ledger
            .last
            .checked_add(1)
            .ok_or_else(|| self.error("landing IDs are exhausted"))?;
        let job = Job {
            id: Id(next),
            request,
            home: self.home.clone(),
            log: self.log_path(Id(next)),
            postsubmit_log: self.postsubmit_log_path(Id(next)),
        };
        disk::encode(&self.path(), &job, ENTRY_BYTES / 2)?;
        ledger.last = next;
        ledger.states.push(State::Queued(job.clone()));
        self.save(&ledger)?;
        Ok(job)
    }

    pub fn lookup(&self, id: Id) -> Result<State> {
        let ledger = self.read()?;
        let position = ledger
            .position(id)
            .map_err(|why| self.error(format!("landing {id}: {why}")))?;
        Ok(ledger.states[position].clone())
    }

    pub fn log_path(&self, id: Id) -> PathBuf {
        self.logs.join(format!("landing-{id}.log"))
    }

    pub fn postsubmit_log_path(&self, id: Id) -> PathBuf {
        self.logs.join(format!("landing-{id}-postsubmit.log"))
    }

    /// Wait for sole ownership of the worker, then settle any predecessor's interrupted claim.
    pub fn worker(&self) -> Result<Worker<'_>> {
        self.worker_with_recovery(|_, _| false)
    }

    /// The recovery probe must prove that this job already moved the default ref to its staged
    /// commit. A missing or ambiguous witness produces a could-not-run receipt.
    pub fn worker_with_recovery(
        &self,
        prove: impl Fn(&Job, &Outcome) -> bool,
    ) -> Result<Worker<'_>> {
        let lock = disk::lock(&self.root.join("worker.lock"))?;
        let worker = Worker {
            queue: self,
            _lock: lock,
        };
        worker.recover(prove)?;
        Ok(worker)
    }

    pub fn record_postsubmit(&self, id: Id, result: Postsubmit) -> Result<Receipt> {
        let _admission = self.admission()?;
        let mut ledger = self.read()?;
        self.finish(&mut ledger, id, Transition::Postsubmit(result, None))
    }

    /// The most recent exact candidate with a passing batch receipt for this repository.
    pub fn pushable(&self, repository: &Path) -> Result<Option<String>> {
        Ok(self.read()?.pushable.get(repository).cloned())
    }

    /// Read the pushable commit and recent and outstanding landings from the same journal.
    pub fn status(&self, repository: &Path) -> Result<(Option<String>, Vec<State>)> {
        let ledger = self.read()?;
        let pushable = ledger.pushable.get(repository).cloned();
        let landings = ledger
            .states
            .into_iter()
            .filter(|state| state.job().request.repository == repository)
            .collect();
        Ok((pushable, landings))
    }

    pub fn has_postsubmit(&self) -> Result<bool> {
        Ok(self.read()?.states.iter().any(
            |state| matches!(state, State::Finished(receipt) if receipt.postsubmit.outstanding() || receipt.retry_id().is_some()),
        ))
    }

    /// A waiter can restart an abandoned drainer without delaying any live owner.
    pub fn worker_alive(&self, postsubmit: bool) -> Result<bool> {
        let name = if postsubmit {
            "postsubmit-worker.lock"
        } else {
            "worker.lock"
        };
        disk::held(&self.root.join(name))
    }

    fn admission(&self) -> Result<FileLock> {
        disk::lock(&self.root.join("admission.lock"))
    }

    fn path(&self) -> PathBuf {
        self.root.join("journal.json")
    }

    fn read(&self) -> Result<Ledger> {
        let ledger: Ledger = disk::read(&self.path(), JOURNAL_BYTES)?.unwrap_or_default();
        ledger.check().map_err(|why| self.error(why))?;
        Ok(ledger)
    }

    fn save(&self, ledger: &Ledger) -> Result<()> {
        let path = self.path();
        disk::save(&path, &disk::encode(&path, ledger, JOURNAL_BYTES)?)
    }

    fn error(&self, reason: impl Into<String>) -> Box<Diagnostic> {
        fault(&self.path(), "used", &std::io::Error::other(reason.into()))
    }

    fn finish(&self, ledger: &mut Ledger, id: Id, transition: Transition) -> Result<Receipt> {
        let position = ledger.position(id).map_err(|why| self.error(why))?;
        let state = &mut ledger.states[position];
        state
            .transition(transition)
            .map_err(|why| self.error(why))?;
        let State::Finished(receipt) = state else {
            return Err(self.error("the landing did not finish"));
        };
        self.archive(receipt)?;
        let receipt = receipt.as_ref().clone();
        self.save_and_trim(ledger)?;
        Ok(receipt)
    }

    fn archive(&self, receipt: &mut Receipt) -> Result<()> {
        let path = receipt.job.receipt_path();
        receipt.history_warning = None;
        let bytes = disk::encode(&path, receipt, ENTRY_BYTES)?;
        receipt.history_warning = disk::save(&path, &bytes).err().map(|e| e.to_string());
        Ok(())
    }

    fn save_and_trim(&self, ledger: &mut Ledger) -> Result<()> {
        let removed = ledger.trim();
        self.save(ledger)?;
        for (job, attempts) in removed {
            prune(&job, attempts);
        }
        Ok(())
    }
}

/// Sole permission to claim or finish a landing. Dropping it never requeues an active claim.
pub struct Worker<'a> {
    queue: &'a LandingQueue,
    _lock: FileLock,
}

impl Worker<'_> {
    pub fn next(&self) -> Result<Option<Job>> {
        let _admission = self.queue.admission()?;
        let mut ledger = self.queue.read()?;
        if ledger.running().is_some() {
            return Err(self
                .queue
                .error("finish the current landing before claiming another"));
        }
        let Some(state) = ledger
            .states
            .iter_mut()
            .find(|state| matches!(state, State::Queued(_)))
        else {
            return Ok(None);
        };
        state
            .transition(Transition::Claim)
            .map_err(|why| self.queue.error(why))?;
        let job = state.job().clone();
        self.queue.save(&ledger)?;
        Ok(Some(job))
    }

    pub fn finish(&self, job: &Job, outcome: Outcome, postsubmit: bool) -> Result<Receipt> {
        self.finish_at(job, outcome, postsubmit, crate::model::now_ms())
    }

    fn finish_at(
        &self,
        job: &Job,
        outcome: Outcome,
        postsubmit: bool,
        finished_at_ms: u64,
    ) -> Result<Receipt> {
        let _admission = self.queue.admission()?;
        let mut ledger = self.queue.read()?;
        if ledger.running() != Some(job) {
            return Err(self.queue.error("the worker does not hold this landing"));
        }
        self.queue.finish(
            &mut ledger,
            job.id,
            Transition::Finish(outcome, postsubmit, finished_at_ms),
        )
    }

    /// Persist the exact gated candidate before changing the default ref.
    pub fn stage(&self, job: &Job, outcome: Outcome) -> Result<()> {
        let _admission = self.queue.admission()?;
        let mut ledger = self.queue.read()?;
        if ledger.running() != Some(job) {
            return Err(self.queue.error("the worker does not hold this landing"));
        }
        let position = ledger
            .position(job.id)
            .map_err(|why| self.queue.error(why))?;
        ledger.states[position]
            .transition(Transition::Stage(outcome))
            .map_err(|why| self.queue.error(why))?;
        self.queue.save(&ledger)
    }

    fn recover(&self, prove: impl Fn(&Job, &Outcome) -> bool) -> Result<()> {
        let _admission = self.queue.admission()?;
        let mut ledger = self.queue.read()?;
        let Some(job) = ledger.running() else {
            return Ok(());
        };
        let id = job.id;
        let settled = match ledger.staged(job) {
            Some(outcome) => prove(job, outcome).then(|| (outcome.clone(), true, None)),
            None => read_interrupted_receipt(job),
        };
        let (outcome, postsubmit, finished_at_ms) =
            settled.unwrap_or_else(|| (Outcome::interrupted(), false, None));
        let observed = finished_at_ms.unwrap_or_else(crate::model::now_ms);
        self.queue.finish(
            &mut ledger,
            id,
            Transition::Finish(outcome, postsubmit, observed),
        )?;
        Ok(())
    }
}

fn read_interrupted_receipt(job: &Job) -> Option<(Outcome, bool, Option<u64>)> {
    let receipt: Receipt = disk::read(&job.receipt_path(), ENTRY_BYTES).ok()??;
    if receipt.job != *job || receipt.log != job.log || !receipt.outcome.matches(job) {
        return None;
    }
    let postsubmit = match receipt.postsubmit {
        PostsubmitState::Absent => false,
        PostsubmitState::Pending if receipt.outcome.verdict == Verdict::Landed => true,
        PostsubmitState::Pending
        | PostsubmitState::Running(_)
        | PostsubmitState::Retry(_)
        | PostsubmitState::Finished(_) => {
            return None;
        }
    };
    Some((receipt.outcome, postsubmit, receipt.landed_at_ms))
}

fn prune(job: &Job, attempts: u32) {
    use rustix::fs::{self, AtFlags, Mode, OFlags};
    let Some(parent) = job
        .log
        .parent()
        .filter(|dir| dir.file_name() == Some(DIRECTORY.as_ref()))
    else {
        return;
    };
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let Ok(fd) = fs::open(parent, flags, Mode::empty()) else {
        return;
    };
    for name in [
        format!("landing-{}.log", job.id),
        format!("landing-{}-postsubmit.log", job.id),
        format!("landing-{}.json", job.id),
    ] {
        let _ = fs::unlinkat(&fd, name, AtFlags::empty());
    }
    for attempt in 2..=attempts {
        if let Some(name) = job.postsubmit_attempt_log(attempt).file_name() {
            let _ = fs::unlinkat(&fd, name, AtFlags::empty());
        }
    }
}

#[cfg(test)]
mod tests;
