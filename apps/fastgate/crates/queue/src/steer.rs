//! Steering the queue: holds, releases and cancels. Each one looks at the run and leaves its mark
//! in one admission transaction, so a waiter that starts in between is treated as running, never
//! left a mark it no longer reads. A project's cancel picks its runs and marks them in the same
//! transaction, so a run that registers meanwhile under a reused ID is never marked for another.
//!
//! A cancel never signals a process found by scanning for its name. A waiting run reads its cancel
//! at its next check and leaves. A running run's launcher reads the mark too, and ends the run's
//! tree. The cancel wakes a live launcher through its pidfd or retires an orphaned slice
//! through its recorded invocation. A run still starting checks the mark before executing.
//! Where the run is cannot always be told: then the cancel is marked, and is exit 3.

use crate::admit::Queue;
use crate::machine::procs;
use crate::model::{Registration, RunId};
use crate::scope::Slice;
use crate::store::{Admission, Liveness, Mark, Presence, RunState, Stage};
use fastgate_diag::{Diagnostic, codes::queue as code};
use serde::Serialize;

/// What a cancel reached.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Reached {
    /// A waiting run, which leaves at its next check.
    Waiter,
    /// A run whose command had not started; it never will.
    BeforeLaunch,
    /// The run's slice, reached through its launcher or the recorded systemd invocation.
    Scope { name: String },
    /// The launcher of a run without systemd, sent SIGTERM, which ends its process group.
    Group { leader: u32 },
    /// A run whose command had already ended, or whose lease was dead and is set aside now.
    Ended,
}

/// One cancelled run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Cancelled {
    pub run: RunId,
    pub state: RunState,
    pub reached: Reached,
}

/// Where a running run's command is, as its launch record says.
enum Target {
    Before,
    /// The slice's folder and name, and whether the command was still starting: then a slice with
    /// no process yet is fine, because the launcher reads the cancel before it starts the command.
    Slice {
        dir: std::path::PathBuf,
        name: String,
        starting: bool,
        supervisor: Option<(u32, u64)>,
        ownership: crate::scope::SliceOwnership,
    },
    Group {
        leader: u32,
        started: u64,
        registration: Option<(crate::model::Registration, String, crate::store::Store)>,
    },
    Ended,
    /// Where the run is cannot be told: why.
    Unknown(String),
}

impl Queue {
    /// Holds a waiting run, or every run of a project, now and later.
    pub fn hold(&self, mark: &Mark) -> fastgate_diag::Result<()> {
        let _a = self.store.admission()?;
        if let Mark::Run(run) = mark {
            match self.store.state(run)? {
                None => return Err(no_such_run(run)),
                Some(RunState::Running) => {
                    let why = format!("run {run} already runs");
                    return Err(Box::new(Diagnostic::error(&code::ALREADY_RUNNING, why)));
                }
                Some(RunState::Waiting) => {}
            }
        }
        self.store.hold(mark)
    }

    /// Removes a hold, and says whether one was there. A run must be in the queue.
    pub fn release(&self, mark: &Mark) -> fastgate_diag::Result<bool> {
        let _a = self.store.admission()?;
        if let Mark::Run(run) = mark
            && self.store.state(run)?.is_none()
        {
            return Err(no_such_run(run));
        }
        self.store.release(mark)
    }

    /// Cancels one run that waits or runs. A dead lease that could not be read is set aside.
    pub fn cancel(&self, run: &RunId) -> fastgate_diag::Result<Cancelled> {
        let a = self.store.admission()?;
        match self.store.state(run)? {
            Some(state) => {
                let marked = self.mark(&a, run, state)?;
                let registration = marked.registration.clone();
                let cancelled = reach(marked)?;
                drop(a);
                if cancelled.reached == Reached::BeforeLaunch
                    && let Some(registration) = registration
                {
                    self.store.recover_cancelled_start(&registration)?;
                }
                Ok(cancelled)
            }
            None if self.retire_dead(&a, run)? => Ok(Cancelled {
                run: run.clone(),
                state: RunState::Running,
                reached: Reached::Ended,
            }),
            None => Err(no_such_run(run)),
        }
    }

    /// Cancel the exact registration returned at submission, even if it has since granted.
    /// Success for a waiting job means it can no longer acquire a grant.
    pub fn cancel_job(&self, registration: &Registration) -> fastgate_diag::Result<Cancelled> {
        if let Some(cancelled) = self.cancel_exact_grant(registration)? {
            return Ok(cancelled);
        }
        if let Err(fault) = self
            .store
            .finish_waiting_job(registration, "cancelled while waiting")
        {
            // A grant may have won admission while the non-start record was staged.
            return self.cancel_exact_grant(registration)?.ok_or(fault);
        }
        Ok(Cancelled {
            run: registration.run.clone(),
            state: RunState::Waiting,
            reached: Reached::Waiter,
        })
    }

    fn cancel_exact_grant(
        &self,
        registration: &Registration,
    ) -> fastgate_diag::Result<Option<Cancelled>> {
        let a = self.store.admission()?;
        if self.store.has_exact_job_grant(&a, registration)? {
            reach(self.mark(&a, &registration.run, RunState::Running)?).map(Some)
        } else {
            Ok(None)
        }
    }

    /// Cancels every run of `project` that waits or runs: chosen and marked in one transaction,
    /// and signalled before the lock is released. Every run is tried.
    pub fn cancel_project(&self, project: &str) -> fastgate_diag::Result<Vec<Cancelled>> {
        let a = self.store.admission()?;
        let scan = self.store.scan()?;
        let mut first = scan.damaged.first().map(|d| {
            Box::new(Diagnostic::error(
                &code::UNREADABLE_ENTRY,
                format!(
                    "cannot verify whether run {} belongs to project {project}: {}",
                    d.run, d.why
                ),
            ))
        });
        let marked = {
            let runs: Vec<RunId> = scan
                .tickets
                .iter()
                .chain(&scan.stalled)
                .filter(|t| t.who.project == project)
                .map(|t| t.run.clone())
                .chain(
                    scan.leases
                        .iter()
                        .filter(|l| {
                            l.lease.ticket.supplemental_parent().is_none()
                                && l.lease.ticket.who.project == project
                        })
                        .map(|l| l.lease.run().clone()),
                )
                .collect();
            let mut marked = Vec::new();
            for run in runs {
                match self
                    .store
                    .state(&run)
                    .and_then(|state| state.map(|state| self.mark(&a, &run, state)).transpose())
                {
                    Ok(Some(m)) => marked.push(m),
                    Ok(None) => {}
                    Err(d) => drop(first.get_or_insert(d)),
                }
            }
            marked
        };
        let mut done = Vec::new();
        for m in marked {
            match reach(m) {
                Ok(c) => done.push(c),
                Err(d) => drop(first.get_or_insert(d)),
            }
        }
        first.map_or(Ok(done), Err)
    }

    /// Marks `run`, in state `state`, cancelled, and says where its command is.
    fn mark(&self, _: &Admission, run: &RunId, state: RunState) -> fastgate_diag::Result<Marked> {
        let lease = if state == RunState::Running {
            match self.store.read_lease(&self.store.lease_path(run)) {
                Ok(lease) => lease,
                // Unreadable contents do not stop cancelling a verified unstarted lease.
                Err(_)
                    if self
                        .store
                        .launch_record(run)
                        .is_ok_and(|r| r.is_some_and(|r| r.before_launch())) =>
                {
                    None
                }
                Err(d) => return Err(d),
            }
        } else {
            None
        };
        if let Some(parent) = lease.as_ref().and_then(|l| l.ticket.supplemental_parent()) {
            return Err(Box::new(Diagnostic::error(
                &code::SIGNAL_FAILED,
                format!(
                    "run {run} only reserves resources for {}; cancel that run",
                    parent.run
                ),
            )));
        }
        let target = self.target(run, state);
        let registration = lease.as_ref().map(|lease| lease.ticket.registration());
        if !matches!(target, Some(Target::Ended)) {
            self.store.mark_cancel(run, lease.map(|l| l.ticket.seq))?;
        }
        Ok(Marked {
            run: run.clone(),
            state,
            target,
            registration,
        })
    }

    /// Sets aside `run`'s lease when it is there and known dead, such as one that cannot be read
    /// whose run's processes are all gone. Says whether it did.
    fn retire_dead(&self, a: &Admission, run: &RunId) -> fastgate_diag::Result<bool> {
        let path = self.store.lease_path(run);
        if self.store.lease_liveness(&path) != Liveness::Dead {
            return Ok(false);
        }
        self.store.reclaim(a, std::slice::from_ref(&path))?;
        Ok(!path.exists())
    }

    /// Where `run`'s command is; `None` for a waiting run.
    fn target(&self, run: &RunId, state: RunState) -> Option<Target> {
        if state == RunState::Waiting {
            return None;
        }
        let record = match self.store.launch_record(run) {
            Ok(Some(record)) => record,
            Ok(None) => return Some(Target::Unknown("it has no launch record".to_owned())),
            Err(d) => return Some(Target::Unknown(d.cause.clone())),
        };
        let registration = match self.target_registration(run, record.registered) {
            Ok(registration) => registration,
            Err(fault) => return Some(Target::Unknown(fault.cause)),
        };
        if let Some((seq, ack)) = record.registered.zip(record.ack.as_deref())
            && crate::launch::acknowledged_end(&self.store, run, seq, ack)
        {
            return Some(Target::Ended);
        }
        let starting = record.awaiting_attachment();
        Some(match record.stage {
            Stage::Admitted if record.before_launch() => Target::Before,
            Stage::Admitted => Target::Unknown("its reservation already left admission".into()),
            Stage::Launching if starting && record.group.is_none() && record.ack.is_some() => {
                Target::Before
            }
            Stage::Ended | Stage::Running if record.presence() == Presence::Absent => Target::Ended,
            Stage::Ended | Stage::Launching | Stage::Running | Stage::Unknown => {
                match (record.slice_dir, record.slice, record.group) {
                    (Some(dir), Some(name), _) => Target::Slice {
                        dir,
                        name,
                        starting,
                        supervisor: record.supervisor,
                        ownership: record.slice_ownership,
                    },
                    (None, _, Some((leader, started))) => Target::Group {
                        leader,
                        started,
                        registration: registration
                            .zip(record.ack)
                            .map(|(registration, ack)| (registration, ack, self.store.clone())),
                    },
                    // The starter records the group under the lock and then the launcher reads
                    // the cancel before it starts the command.
                    (None, _, None) if starting => Target::Before,
                    _ => Target::Unknown("its launch record names no slice or group".to_owned()),
                }
            }
        })
    }

    fn target_registration(
        &self,
        run: &RunId,
        seq: Option<u64>,
    ) -> fastgate_diag::Result<Option<Registration>> {
        let Some(seq) = seq else {
            return Ok(None);
        };
        let registration = self
            .store
            .read_lease(&self.store.lease_path(run))?
            .filter(|lease| lease.ticket.seq == seq)
            .map(|lease| lease.ticket.registration())
            .ok_or_else(|| no_such_run(run))?;
        self.store.registered_launch(&registration)?;
        Ok(Some(registration))
    }
}

/// A run marked cancelled, and where its command is.
struct Marked {
    run: RunId,
    state: RunState,
    target: Option<Target>,
    registration: Option<Registration>,
}

/// Signals a marked registration while its identity is still protected by the admission lock.
fn reach(m: Marked) -> fastgate_diag::Result<Cancelled> {
    let unknown = |why: &str| {
        Box::new(Diagnostic::error(
            &code::SIGNAL_FAILED,
            format!(
                "run {} is marked cancelled, but where its command runs cannot be told: {why}; \
                 it ends when its launcher reads the mark, or when its command ends",
                m.run
            ),
        ))
    };
    let reached = match m.target {
        None => Reached::Waiter,
        Some(Target::Before) => Reached::BeforeLaunch,
        Some(Target::Ended) => Reached::Ended,
        Some(Target::Unknown(why)) => return Err(unknown(&why)),
        Some(Target::Slice {
            dir,
            name,
            starting,
            supervisor,
            ownership,
        }) => {
            let Some(slice) = Slice::from_dir(&dir).filter(|s| s.name == name) else {
                return Err(unknown(&format!(
                    "{} is not the run's slice",
                    dir.display()
                )));
            };
            if starting {
                Reached::BeforeLaunch
            } else {
                let signalled = match supervisor {
                    Some((pid, started)) => {
                        procs::signal_pinned(pid, started).map_err(|why| unknown(&why))?
                    }
                    None => false,
                };
                if !signalled {
                    slice.stop_owned(&ownership, true).map_err(|error| {
                        unknown(&format!(
                            "the recorded slice invocation could not be retired at {error}"
                        ))
                    })?;
                }
                Reached::Scope { name }
            }
        }

        Some(Target::Group {
            leader,
            started,
            registration,
        }) => reach_group(leader, started, registration).map_err(|why| unknown(&why))?,
    };
    Ok(Cancelled {
        run: m.run,
        state: m.state,
        reached,
    })
}

fn reach_group(
    leader: u32,
    started: u64,
    registration: Option<(crate::model::Registration, String, crate::store::Store)>,
) -> Result<Reached, String> {
    if procs::signal_pinned(leader, started)? {
        return Ok(Reached::Group { leader });
    }
    match procs::group_presence(leader, started) {
        Presence::Absent => return Ok(Reached::Ended),
        Presence::Unknown(why) => return Err(why),
        Presence::Retiring | Presence::Present => {}
    }
    if let Some((registration, name, store)) = registration {
        let ack = crate::launch::acknowledged_process(&store, &registration, &name)?;
        let path = store.dir("launch").join(&name);
        let mut reached = false;
        for anchor in ack
            .into_iter()
            .chain(crate::machine::group::anchors(&path)?)
        {
            reached |= procs::signal_identity(anchor.0, anchor.1, rustix::process::Signal::KILL)?;
        }
        if reached {
            return Ok(Reached::Group { leader });
        }
    }
    Err("its process group is populated but no recorded member still identifies it".into())
}

fn no_such_run(run: &RunId) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::NO_SUCH_RUN,
        format!("no run in the queue has the ID `{run}`"),
    ))
}
