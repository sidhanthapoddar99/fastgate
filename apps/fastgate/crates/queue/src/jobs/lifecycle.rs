//! A job's grant remains attached to its exact registration until verified retirement.

use super::output::OutputCommit;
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
    Publishing(OwnedGrant),
    Admitted { lease: OwnedGrant, handoff: Handoff },
    Running(OwnedGrant),
    Done(Verdict),
    Published(Box<OutputCommit>),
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
pub struct AdmittedJob(pub(crate) Box<Lease>);

impl AdmittedJob {
    pub fn matches_target(&self, project: &fastgate_home::ProjectId, target: &str) -> bool {
        let who = &self.0.record().ticket.who;
        who.project == project.as_str()
            && who.target.strip_prefix("run:target:").is_some_and(|label| {
                label == target
                    || label
                        .strip_prefix(target)
                        .and_then(|tail| tail.strip_prefix(':'))
                        .is_some_and(|digest| {
                            digest.len() == 64
                                && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
                        })
            })
    }

    /// The exact environment of this grant, before a payload starts.
    pub fn environment(&self) -> Vec<(String, String)> {
        self.0.env()
    }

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
    PrepareGrant(OwnedGrant),
    Grant(&'a OwnedGrant),
    Reserve(&'a Registration, &'a str, &'a str),
    Authorize(&'a Registration, &'a str),
    Started(&'a Registration, &'a str),
    Close(String),
    Recover(&'a Registration, Recovery),
    Complete(&'a Registration, Verdict, &'a Finished),
    Publish(Box<OutputCommit>, &'a Finished),
    NoLaunch(&'a Registration, String),
    RetireUnstarted(&'a Registration, &'a str, String),
}

/// Recovery never judges a lost worker report. Its caller proves the exact lease and tree.
pub enum Recovery {
    /// A pristine launch record and verified retirement of the physical grant.
    UnpublishedLaunch,
    Retired,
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
            Phase::Admitted { lease, .. } | Phase::Running(lease) => Some(lease),
            Phase::Blocked
            | Phase::Waiting
            | Phase::Publishing(_)
            | Phase::Done(_)
            | Phase::Published(_) => None,
        }
    }

    pub(crate) fn publishing_or_granted(&self) -> Option<&OwnedGrant> {
        match &self.phase {
            Phase::Publishing(lease) => Some(lease),
            _ => self.owned_grant(),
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
            Phase::Published(_) => Some(&Verdict::Pass),
            _ => None,
        }
    }

    pub(crate) fn advance(&mut self, event: Move<'_>, now_ms: u64) -> bool {
        let next = match event {
            Move::Ready if self.in_time(now_ms) && self.phase == Phase::Blocked => {
                Some(Phase::Waiting)
            }
            Move::PrepareGrant(lease) => self.prepare_grant(lease, now_ms),
            Move::Grant(lease) => self.accept_grant(lease, now_ms),
            Move::Reserve(registration, input, receipt) => {
                self.reserve(registration, input, receipt, now_ms)
            }
            Move::Authorize(registration, receipt) => self.authorize(registration, receipt, now_ms),
            Move::Started(registration, receipt) => self.started(registration, receipt),
            Move::Close(reason) => self.close(reason),
            Move::Recover(registration, proof) => self.recover(registration, proof),
            Move::Complete(registration, report, proof) => {
                self.complete(registration, &report, proof)
            }
            Move::Publish(output, proof) => self.publish(output, proof),
            Move::NoLaunch(registration, why) => self.no_launch(registration, None, why),
            Move::RetireUnstarted(registration, receipt, why) => {
                self.no_launch(registration, Some(receipt), why)
            }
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

    fn prepare_grant(&self, lease: OwnedGrant, now_ms: u64) -> Option<Phase> {
        (self.phase == Phase::Waiting
            && self.in_time(now_ms)
            && lease.registration.run == self.id
            && lease.registration.seq != 0)
            .then_some(Phase::Publishing(lease))
    }

    fn accept_grant(&self, lease: &OwnedGrant, now_ms: u64) -> Option<Phase> {
        let Phase::Publishing(prepared) = &self.phase else {
            return None;
        };
        (prepared == lease && self.in_time(now_ms)).then(|| Phase::Admitted {
            lease: lease.clone(),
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

    fn close(&self, reason: String) -> Option<Phase> {
        matches!(self.phase, Phase::Blocked | Phase::Waiting)
            .then_some(Phase::Done(Verdict::NotRun(reason)))
    }

    fn recover(&self, registration: &Registration, proof: Recovery) -> Option<Phase> {
        let lease = self.publishing_or_granted()?;
        if lease.registration != *registration {
            return None;
        }
        match proof {
            Recovery::UnpublishedLaunch
                if matches!(
                    self.phase,
                    Phase::Publishing(_)
                        | Phase::Admitted {
                            handoff: Handoff::Pending | Handoff::Reserved(_),
                            ..
                        }
                ) =>
            {
                Some(Phase::Done(Verdict::NotRun(
                    "the grant never launched".into(),
                )))
            }
            Recovery::UnpublishedLaunch => None,
            Recovery::Retired => Some(Phase::Done(Verdict::Unjudged(
                "the tree retired before its coordinator recorded a verdict".into(),
            ))),
        }
    }

    fn no_launch(
        &self,
        registration: &Registration,
        receipt: Option<&str>,
        why: String,
    ) -> Option<Phase> {
        let Phase::Admitted { lease, handoff } = &self.phase else {
            return None;
        };
        let exact = match (handoff, receipt) {
            (Handoff::Pending, None) => true,
            (Handoff::Reserved(expected), Some(receipt)) => expected == receipt,
            _ => false,
        };
        (lease.registration == *registration && exact).then_some(Phase::Done(Verdict::NotRun(why)))
    }

    fn publish(&self, output: Box<OutputCommit>, proof: &Finished) -> Option<Phase> {
        let Phase::Running(grant) = &self.phase else {
            return None;
        };
        (grant.registration == output.producer
            && output.id.producer() == &self.id
            && output.id.invocation() == &self.invocation
            && judge(&Verdict::Pass, proof) == Verdict::Pass)
            .then_some(Phase::Published(output))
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
            if exit.code().is_some_and(|code| code != 0)
                && proof.left == 0
                && *report == Verdict::Fail =>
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
