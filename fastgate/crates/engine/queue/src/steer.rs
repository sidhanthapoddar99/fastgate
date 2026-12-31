//! Cancelling a queue run binds the mark to its registration. A project cancel picks and marks
//! its runs in one admission transaction, guarding against a reused run ID.
//!
//! A cancel never signals a process found by scanning for its name. A waiting run reads its cancel
//! at its next check and leaves. A running run's launcher reads the mark too, and ends the run's
//! tree. The cancel wakes a live launcher through its pidfd or retires an orphaned slice
//! through its recorded invocation. A run still starting checks the mark before executing.
//! Where the run is cannot always be told: then the cancel is marked, and is exit 3.

use crate::admit::Queue;
use crate::machine::procs;
use crate::store::{Admission, LaunchPhase, Liveness, Presence, RunState};
use fastgate_base::RunId;
use fastgate_base::process::Birth;
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_exec::isolation::handle::Handle;
use fastgate_exec::isolation::stop::StopStep;
use fastgate_exec::isolation::{Backend, Reopened};
use fastgate_schedule::model::Registration;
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
    /// The run's Job Object, by its name: its launcher reads the mark and ends it, or the kernel
    /// ended it when its last handle closed.
    Job { name: String },
    /// The run's session, by its leader: its launcher was signalled, or the session's recorded
    /// members were stopped.
    Session { leader: u32 },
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
    /// The slice the record names, and whether the command was still starting: then a slice with
    /// no process yet is fine, because the launcher reads the cancel before it starts the command.
    Slice {
        unit: Handle,
        name: String,
        starting: bool,
        supervisor: Option<(u32, u64)>,
    },
    Group {
        leader: u32,
        started: u64,
        registration: Option<(
            fastgate_schedule::model::Registration,
            String,
            crate::store::Store,
        )>,
    },
    /// A unit the record keeps whole, held by its launcher for the run's whole life.
    Kept(Handle),
    Ended,
    /// Where the run is cannot be told: why.
    Unknown(String),
}

impl Queue {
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
                            !l.lease.kept_service()
                                && !l.lease.ticket.service_release()
                                && l.lease.ticket.supplemental_parent().is_none()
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
        let mut unstarted = Vec::new();
        for m in marked {
            let registration = m.registration.clone();
            match reach(m) {
                Ok(c) => {
                    if c.reached == Reached::BeforeLaunch {
                        unstarted.extend(registration);
                    }
                    done.push(c);
                }
                Err(d) => drop(first.get_or_insert(d)),
            }
        }
        drop(a);
        for registration in unstarted {
            let settled = self.store.recover_cancelled_start(&registration);
            first = first.or(settled.err());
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
        if lease.as_ref().is_some_and(|l| l.ticket.service_release()) {
            return Err(Diagnostic::error(&code::SIGNAL_FAILED,
                format!("{run} holds a resource cleanup grant. Let cleanup finish or recover it with fastgate resources gc")).boxed());
        }
        if lease.as_ref().is_some_and(|l| l.kept_service()) {
            return Err(Diagnostic::error(&code::SIGNAL_FAILED,
                format!("{run} holds a prepared resource. Use fastgate resources gc after its borrowers finish")).boxed());
        }
        if let Some(parent) = lease.as_ref().and_then(|l| l.ticket.supplemental_parent()) {
            return Err(Box::new(Diagnostic::error(
                &code::SIGNAL_FAILED,
                format!(
                    "run {run} only reserves resources for {}; cancel that run",
                    parent.run
                ),
            )));
        }
        if let Some(lease) = &lease
            && let Ok(Some(record)) = self.store.launch_record(run)
            && self.store.service_remainder(lease, &record).is_some()
        {
            return Err(Diagnostic::error(&code::SIGNAL_FAILED,
                format!("run {run} ended with services still registered. Retry cleanup with fastgate resources gc")).next("fastgate resources gc").boxed());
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
        let phase = LaunchPhase::read(&record);
        Some(match phase {
            LaunchPhase::Admitted { .. } if record.before_launch() => Target::Before,
            LaunchPhase::Admitted { .. } => {
                Target::Unknown("its reservation already left admission".into())
            }
            LaunchPhase::Launching | LaunchPhase::UnitRecorded(Handle::Slice { .. })
                if starting && record.ack.is_some() =>
            {
                Target::Before
            }
            LaunchPhase::Ended { .. } | LaunchPhase::Started { .. }
                if self.store.launch_presence(&record) == Presence::Absent =>
            {
                Target::Ended
            }
            LaunchPhase::Launching
            | LaunchPhase::UnitRecorded(_)
            | LaunchPhase::Started { .. }
            | LaunchPhase::Ended { .. }
            | LaunchPhase::Unknown { .. } => match phase.unit() {
                Some(unit @ Handle::Slice { unit: name, .. }) if !name.is_empty() => {
                    Target::Slice {
                        name: name.clone(),
                        unit: unit.clone(),
                        starting,
                        supervisor: record.supervisor,
                    }
                }
                Some(Handle::Group { leader }) => Target::Group {
                    leader: leader.pid,
                    started: match leader.birth {
                        Birth::LinuxTicks { ticks, .. } => ticks,
                        _ => 0,
                    },
                    registration: registration
                        .zip(record.ack)
                        .map(|(registration, ack)| (registration, ack, self.store.clone())),
                },
                Some(unit) if unit.holder().is_some() => Target::Kept(unit.clone()),
                // The starter records the group under the lock and then the launcher reads the
                // cancel before it starts the command.
                None if starting => Target::Before,
                _ => Target::Unknown("its launch record names no slice or group".to_owned()),
            },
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
            unit,
            name,
            starting,
            supervisor,
        }) => {
            let slice = match Backend::naming(&unit).and_then(|backend| backend.reopen(&unit)) {
                Ok(Reopened::Unit(slice)) => Some(slice),
                Ok(Reopened::Gone(_)) => None,
                Err(why) => return Err(unknown(&why)),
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
                if !signalled && let Some(slice) = slice {
                    slice.stop(StopStep::Hard).map_err(|error| {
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
        Some(Target::Kept(unit)) => reach_kept(&unit).map_err(|why| unknown(&why))?,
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
    registration: Option<(
        fastgate_schedule::model::Registration,
        String,
        crate::store::Store,
    )>,
) -> Result<Reached, String> {
    if procs::signal_pinned(leader, started)? {
        return Ok(Reached::Group { leader });
    }
    let ledger = registration.as_ref().map(|(_, name, store)| {
        crate::machine::witness::witness_file(&store.dir("launch").join(name))
    });
    match procs::group_presence(leader, started, ledger.as_deref()) {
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
            .chain(crate::machine::witness::anchors(&path)?)
        {
            reached |= procs::signal_identity(anchor.0, anchor.1, procs::Signal::KILL)?;
        }
        if reached {
            return Ok(Reached::Group { leader });
        }
    }
    Err("its process group is populated but no recorded member still identifies it".into())
}

/// Reaches a unit its launcher holds. A live launcher reads the mark and stops the unit itself;
/// once it is gone, the unit is stopped here, or is shown to be gone already.
fn reach_kept(unit: &Handle) -> Result<Reached, String> {
    use fastgate_base::process::Alive;
    let reached = crate::machine::units::reached(unit)
        .ok_or("the launch record keeps a unit this platform cannot reach")?;
    let holder = unit.holder().ok_or("the kept unit names no launcher")?;
    match holder.alive() {
        Alive::Yes => return Ok(reached),
        Alive::No => {}
        Alive::Unknown(why) => return Err(why),
    }
    match Backend::naming(unit).and_then(|backend| backend.reopen(unit))? {
        Reopened::Gone(_) => Ok(Reached::Ended),
        Reopened::Unit(kept) => {
            kept.stop(StopStep::Hard)
                .map_err(|why| format!("the kept unit could not be stopped: {why}"))?;
            Ok(reached)
        }
    }
}

fn no_such_run(run: &RunId) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::NO_SUCH_RUN,
        format!("no run in the queue has the ID `{run}`"),
    ))
}
