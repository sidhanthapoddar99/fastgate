//! Change queue marks under the same lock as admission.

use crate::model::Ticket;
use crate::store::{self, Mark, Phase, RunState};
use crate::{Queue, RunId};
use fastgate_diag::{Diagnostic, Result, codes::queue as code};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Reached {
    Waiter,
    BeforeLaunch,
    Requested,
    Ended,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Cancelled {
    pub run: RunId,
    pub state: RunState,
    pub reached: Reached,
}

impl Queue {
    pub fn hold(&self, mark: &Mark) -> Result<()> {
        let _locked = self.store.admission()?;
        if let Mark::Run(run) = mark {
            match self.store.state(run)? {
                Some(RunState::Waiting) => {}
                Some(RunState::Running) => {
                    return Err(Diagnostic::error(
                        &code::ALREADY_RUNNING,
                        format!("run {run} already runs"),
                    )
                    .into());
                }
                None => return Err(missing(run)),
            }
        }
        self.store.mark(mark, true)?;
        Ok(())
    }

    pub fn release(&self, mark: &Mark) -> Result<bool> {
        let _locked = self.store.admission()?;
        self.store.mark(mark, false)
    }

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
