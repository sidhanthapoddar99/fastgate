//! Older job records and their recovery transitions.

use crate::clock::boot_ms;
use fastgate_base::RunId;
use fastgate_schedule::model::{Grant, Registration};
use serde::{Deserialize, Serialize};

/// One job in a frozen invocation. The identity belongs to the immutable input view.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Job {
    id: RunId,
    invocation: Registration,
    input: String,
    boot: String,
    deadline_ms: u64,
    phase: Phase,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "phase", content = "detail", rename_all = "kebab-case")]
pub(crate) enum Phase {
    Blocked,
    Waiting,
    Publishing(OwnedGrant),
    Admitted { lease: OwnedGrant, handoff: Handoff },
    Running(OwnedGrant),
    Done(Verdict),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct OwnedGrant {
    pub registration: Registration,
    pub grant: Grant,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Handoff {
    Pending,
    Reserved(String),
    Consumed(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verdict", content = "reason", rename_all = "kebab-case")]
pub(crate) enum Verdict {
    Pass,
    Fail,
    NotRun(String),
    Stopped(String),
    Unjudged(String),
}

pub(crate) enum Move<'a> {
    Close(String),
    Recover(&'a Registration, Recovery),
}

/// Recovery never judges a lost worker report. Its caller proves the exact lease and tree.
pub(crate) enum Recovery {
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

    pub(crate) fn id(&self) -> &RunId {
        &self.id
    }

    pub(crate) fn invocation(&self) -> &Registration {
        &self.invocation
    }

    pub(crate) fn on_boot(&self, boot: &str) -> bool {
        self.boot == boot
    }

    pub(crate) fn phase(&self) -> &Phase {
        &self.phase
    }

    pub(crate) fn owned_grant(&self) -> Option<&OwnedGrant> {
        match &self.phase {
            Phase::Admitted { lease, .. } | Phase::Running(lease) => Some(lease),
            Phase::Blocked | Phase::Waiting | Phase::Publishing(_) | Phase::Done(_) => None,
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
        boot_ms() < self.deadline_ms
    }

    pub(crate) fn result(&self) -> Option<&Verdict> {
        match &self.phase {
            Phase::Done(result) => Some(result),
            _ => None,
        }
    }

    pub(crate) fn advance(&mut self, event: Move<'_>) -> bool {
        let next = match event {
            Move::Close(reason) => self.close(reason),
            Move::Recover(registration, proof) => self.recover(registration, proof),
        };
        let Some(next) = next else {
            return false;
        };
        self.phase = next;
        true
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
}
