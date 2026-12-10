//! Change queue marks under the same lock as admission.

use crate::Queue;
use crate::store::{self, Phase, RunState};
use fastgate_base::RunId;
use fastgate_diag::{Diagnostic, Result, codes::queue as code};
use fastgate_schedule::model::Ticket;
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Reached {
    Waiter,
    BeforeLaunch,
    Requested,
    /// The run's Job Object, by its name: its launcher reads the mark and ends it, or the kernel
    /// ended it when its last handle closed.
    Job {
        name: String,
    },
    /// The run's session, by its leader: its launcher was signalled, or the session's recorded
    /// members were stopped.
    Session {
        leader: u32,
    },
    Ended,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Cancelled {
    pub run: RunId,
    pub state: RunState,
    pub reached: Reached,
}

impl Queue {
    pub fn cancel(&self, run: &RunId) -> Result<Cancelled> {
        let _locked = self.store.admission()?;
        self.cancel_locked(run)
    }

    pub fn cancel_project(&self, project: &str) -> Result<Vec<Cancelled>> {
        let _locked = self.store.admission()?;
        let scan = self.store.scan(false)?;
        scan.leases
            .iter()
            .map(|live| &live.lease.ticket)
            .chain(&scan.tickets)
            .filter(|ticket| ticket.who.project == project)
            .map(|ticket| self.cancel_locked(&ticket.run))
            .collect()
    }

    fn cancel_locked(&self, run: &RunId) -> Result<Cancelled> {
        if let Some(row) = self.store.active(run)? {
            let reached = match row.phase {
                Phase::Granted => Reached::BeforeLaunch,
                Phase::Launching | Phase::Running(_) if self.store.owner_alive(run)? => {
                    Reached::Requested
                }
                Phase::Launching | Phase::Running(_) => {
                    return Err(Diagnostic::error(
                        &code::SIGNAL_FAILED,
                        format!("run {run} has no live supervisor to receive cancellation"),
                    )
                    .into());
                }
                Phase::Retired => Reached::Ended,
            };
            if reached != Reached::Ended {
                self.store.mark_cancel(&row.lease.ticket.registration())?;
            }
            return Ok(Cancelled {
                run: run.clone(),
                state: RunState::Running,
                reached,
            });
        }
        if let Some(ticket) = store::read::<Ticket>(&self.store.ticket_path(run))?
            && self.store.owner_alive(run)?
        {
            self.store.mark_cancel(&ticket.registration())?;
            return Ok(Cancelled {
                run: run.clone(),
                state: RunState::Waiting,
                reached: Reached::Waiter,
            });
        }
        Err(missing(run))
    }
}

fn missing(run: &RunId) -> Box<Diagnostic> {
    Diagnostic::error(&code::NO_SUCH_RUN, format!("run {run} is not in the queue")).into()
}
