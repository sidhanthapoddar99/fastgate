//! A job's grant remains attached to its exact registration until verified retirement.

use crate::model::{Grant, Registration, RunId, boot_ms};
use crate::{Ended, Finished, Lease};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

/// One job in a frozen invocation. The identity belongs to the immutable input view.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Job {
    id: RunId,
    invocation: Registration,
    input: String,
    boot: String,
    deadline_ms: u64,
    phase: Phase,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "phase", content = "detail", rename_all = "kebab-case")]
pub enum Phase {
    Blocked,
    Waiting,
    Admitted { lease: OwnedGrant, handoff: Handoff },
    Running(OwnedGrant),
    Ending { lease: OwnedGrant, report: Verdict },
    Done(Verdict),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnedGrant {
    pub registration: Registration,
    pub grant: Grant,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Handoff {
    Pending,
    Reserved(String),
    Consumed(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verdict", content = "reason", rename_all = "kebab-case")]
pub enum Verdict {
    Pass,
    Fail,
    NotRun(String),
    Stopped(String),
    Unjudged(String),
}

/// A durable job's owned queue lease. Payload authorization belongs to its job handoff.
#[derive(Debug)]
pub struct AdmittedJob(pub(crate) Lease);

impl AdmittedJob {
    pub fn grant(&self) -> OwnedGrant {
        let lease = self.0.record();
        OwnedGrant {
            registration: lease.ticket.registration(),
            grant: lease.grant,
        }
    }
}

/// Transactions deliver evidence for the exact grant. Retirement comes from the starter after
/// verifying the result and that the whole owned tree is gone.
pub enum Move<'a> {
    Ready,
    Grant(OwnedGrant),
    Reserve(&'a Registration, &'a str, &'a str),
    Authorize(&'a Registration, &'a str),
    Started(&'a Registration, &'a str),
    Report(&'a Registration, Verdict),
    Close(String),
    Retired(&'a Registration, &'a Finished),
    Complete(&'a Registration, Verdict, &'a Finished),
    NoLaunch(&'a Registration, String),
}

impl Job {
    pub(crate) fn new(
        id: RunId,
        invocation: Registration,
        input: String,
        boot: String,
        deadline_ms: u64,
    ) -> Self {
        Self {
            id,
            invocation,
            input,
            boot,
            deadline_ms,
            phase: Phase::Blocked,
        }
    }

    pub fn id(&self) -> &RunId {
        &self.id
    }

    pub fn invocation(&self) -> &Registration {
        &self.invocation
    }

    pub fn input(&self) -> &str {
        &self.input
    }

    pub(crate) fn on_boot(&self, boot: &str) -> bool {
        self.boot == boot
    }

    pub fn phase(&self) -> &Phase {
        &self.phase
    }

    pub(crate) fn owned_grant(&self) -> Option<&OwnedGrant> {
        match &self.phase {
            Phase::Admitted { lease, .. } | Phase::Running(lease) | Phase::Ending { lease, .. } => {
                Some(lease)
            }
            Phase::Blocked | Phase::Waiting | Phase::Done(_) => None,
        }
    }

    pub(crate) fn deadline_tick(&self) -> u64 {
        self.deadline_ms
    }

    pub(crate) fn live(&self) -> bool {
        self.in_time(boot_ms())
    }

    pub(crate) fn deadline(&self) -> Option<Instant> {
        let now = Instant::now();
        let remaining = self.deadline_ms.checked_sub(boot_ms())?;
        now.checked_add(Duration::from_millis(remaining))
    }

    pub fn result(&self) -> Option<&Verdict> {
        match &self.phase {
            Phase::Done(result) => Some(result),
            _ => None,
        }
    }

    pub(crate) fn advance(&mut self, event: Move<'_>, now_ms: u64) -> bool {
        let next = match event {
            Move::Ready if self.in_time(now_ms) && self.phase == Phase::Blocked => {
                Some(Phase::Waiting)
            }
            Move::Grant(lease) => self.accept_grant(lease, now_ms),
            Move::Reserve(registration, input, receipt) => {
                self.reserve(registration, input, receipt, now_ms)
            }
            Move::Authorize(registration, receipt) => self.authorize(registration, receipt, now_ms),
            Move::Started(registration, receipt) => self.started(registration, receipt),
            Move::Report(registration, report) => self.report(registration, report),
            Move::Close(reason) => self.close(reason),
            Move::Retired(registration, proof) => self.retired(registration, proof),
            Move::Complete(registration, report, proof) => {
                self.complete(registration, &report, proof)
            }
            Move::NoLaunch(registration, why) => self.no_launch(registration, why),
            _ => None,
        };
        let Some(next) = next else {
            return false;
        };
        self.phase = next;
        true
    }

    fn in_time(&self, now_ms: u64) -> bool {
        now_ms < self.deadline_ms
    }

    fn accept_grant(&self, lease: OwnedGrant, now_ms: u64) -> Option<Phase> {
        (self.phase == Phase::Waiting
            && self.in_time(now_ms)
            && lease.registration.run == self.id
            && lease.registration.seq != 0)
            .then_some(Phase::Admitted {
                lease,
                handoff: Handoff::Pending,
            })
    }

    fn reserve(
        &self,
        registration: &Registration,
        input: &str,
        receipt: &str,
        now_ms: u64,
    ) -> Option<Phase> {
        let Phase::Admitted {
            lease,
            handoff: Handoff::Pending,
        } = &self.phase
        else {
            return None;
        };
        (self.in_time(now_ms) && lease.registration == *registration && self.input == input).then(
            || Phase::Admitted {
                lease: lease.clone(),
                handoff: Handoff::Reserved(receipt.into()),
            },
        )
    }

    fn authorize(&self, registration: &Registration, receipt: &str, now_ms: u64) -> Option<Phase> {
        let Phase::Admitted {
            lease,
            handoff: Handoff::Reserved(reserved),
        } = &self.phase
        else {
            return None;
        };
        (self.in_time(now_ms) && lease.registration == *registration && reserved == receipt).then(
            || Phase::Admitted {
                lease: lease.clone(),
                handoff: Handoff::Consumed(receipt.into()),
            },
        )
    }

    fn started(&self, registration: &Registration, receipt: &str) -> Option<Phase> {
        let Phase::Admitted {
            lease,
            handoff: Handoff::Consumed(consumed),
        } = &self.phase
        else {
            return None;
        };
        (lease.registration == *registration && consumed == receipt)
            .then(|| Phase::Running(lease.clone()))
    }

    fn report(&self, registration: &Registration, report: Verdict) -> Option<Phase> {
        let Phase::Running(lease) = &self.phase else {
            return None;
        };
        (lease.registration == *registration).then(|| Phase::Ending {
            lease: lease.clone(),
            report,
        })
    }

    fn close(&self, reason: String) -> Option<Phase> {
        match &self.phase {
            Phase::Blocked | Phase::Waiting => Some(Phase::Done(Verdict::NotRun(reason))),
            Phase::Admitted { lease, .. } | Phase::Running(lease) | Phase::Ending { lease, .. } => {
                Some(Phase::Ending {
                    lease: lease.clone(),
                    report: Verdict::Unjudged(reason),
                })
            }
            Phase::Done(_) => None,
        }
    }

    fn retired(&self, registration: &Registration, proof: &Finished) -> Option<Phase> {
        let Phase::Ending { lease, report } = &self.phase else {
            return None;
        };
        (lease.registration == *registration).then(|| Phase::Done(judge(report, proof)))
    }

    fn no_launch(&self, registration: &Registration, why: String) -> Option<Phase> {
        let Phase::Admitted {
            lease,
            handoff: Handoff::Pending,
        } = &self.phase
        else {
            return None;
        };
        (lease.registration == *registration).then_some(Phase::Done(Verdict::NotRun(why)))
    }

    fn complete(
        &self,
        registration: &Registration,
        report: &Verdict,
        proof: &Finished,
    ) -> Option<Phase> {
        let lease = self.owned_grant()?;
        if lease.registration != *registration {
            return None;
        }
        Some(match &self.phase {
            Phase::Ending { report, .. } => Phase::Done(judge(report, proof)),
            Phase::Running(_) => Phase::Done(judge(report, proof)),
            _ => Phase::Done(judge(
                &Verdict::Unjudged("the job has no verified exec receipt".into()),
                proof,
            )),
        })
    }
}

fn judge(report: &Verdict, proof: &Finished) -> Verdict {
    let reason = || match report {
        Verdict::Unjudged(why) => why.clone(),
        _ => "the job was cancelled".into(),
    };
    match &proof.ended {
        Ended::NotRun(why) => Verdict::NotRun(why.clone()),
        Ended::Retired(why) => Verdict::Unjudged(why.clone()),
        Ended::Cancelled(None) => Verdict::NotRun(reason()),
        Ended::Cancelled(Some(_)) => Verdict::Stopped(reason()),
        Ended::Exited(exit) if exit.success() && proof.left == 0 && *report == Verdict::Pass => {
            Verdict::Pass
        }
        Ended::Exited(exit)
            if exit.code() == Some(1) && proof.left == 0 && *report == Verdict::Fail =>
        {
            Verdict::Fail
        }
        Ended::Exited(_) if matches!(report, Verdict::Unjudged(_)) => report.clone(),
        Ended::Exited(_) => {
            Verdict::Unjudged("the worker verdict and retirement evidence disagree".into())
        }
    }
}

#[cfg(test)]
mod tests;
