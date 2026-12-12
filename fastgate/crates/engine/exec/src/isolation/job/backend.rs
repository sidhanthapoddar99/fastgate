//! The isolation interface on Windows, where the Job backend is the only one.

use super::Driver;
use super::os::{Job, OsQuery};
use super::presence::{Recorded, deaths, presence};
use crate::capabilities::Declared;
use crate::isolation::handle::{Handle, Membership, Presence, Swept};
use crate::isolation::spec::UnitSpec;
use crate::isolation::{Backend, CreateFault, Held, Reopened, Unit};
use fastgate_base::process::Identity;
use std::path::Path;
use std::time::Instant;

/// What this host's Jobs hold, probed once per process.
pub(in crate::isolation) fn declared() -> Declared {
    static DECLARED: std::sync::OnceLock<Declared> = std::sync::OnceLock::new();
    DECLARED.get_or_init(super::os::probe).clone()
}

fn run_job(handle: &Handle) -> Result<Recorded<'_>, String> {
    match handle {
        Handle::Job {
            name,
            launcher,
            session,
        } if super::is_run_job_name(name) => Ok(Recorded {
            name,
            launcher,
            session: *session,
            emptied: false,
        }),
        Handle::Job { .. } => Err("only a run Job can be found by its name".into()),
        _ => Err("the unit belongs to another backend".into()),
    }
}

impl Backend {
    /// Makes the unit `spec` asks for. `record` is given its name before anything can run in it.
    pub fn create(
        &self,
        parent: Option<&Unit>,
        spec: &UnitSpec,
        record: &dyn Fn(&Handle) -> Result<(), String>,
    ) -> Result<Unit, CreateFault> {
        let Self::Job(Driver) = self;
        crate::isolation::unit::create_job(parent, spec, record)
    }

    /// Starts `plan` in `unit`, held suspended until released.
    pub fn spawn(&self, unit: &Unit, plan: &super::Plan<'_>) -> std::io::Result<Held> {
        unit.spawn_job(plan)
    }

    /// Whether `who` is a process of the run Job `handle` names.
    pub fn membership(&self, handle: &Handle, who: &Identity) -> Membership {
        let job = match run_job(handle) {
            Ok(job) => job,
            Err(why) => return Membership::Unknown(why),
        };
        let opened = match Job::open(job.name) {
            Ok(opened) => opened,
            Err(e) => return Membership::Unknown(format!("Job {}: {e:?}", job.name)),
        };
        match opened.contains(who) {
            Ok(true) => Membership::Member,
            Ok(false) => Membership::NotMember,
            Err(e) => Membership::Unknown(e.to_string()),
        }
    }

    /// Whether the run Job `handle` names still holds work. Its launcher, recorded in the
    /// handle, is what answers while it runs, so `supervisor` is not read.
    pub fn presence(&self, handle: &Handle, supervisor: Option<&Identity>) -> Presence {
        self.presence_in(handle, supervisor, None)
    }

    pub fn presence_in(
        &self,
        handle: &Handle,
        supervisor: Option<&Identity>,
        ledger: Option<&Path>,
    ) -> Presence {
        let _ = supervisor;
        match run_job(handle) {
            Ok(mut job) => {
                job.emptied =
                    ledger.is_some_and(|file| super::emptied::read_for(file, job.launcher));
                presence(&OsQuery, job, deaths(), Instant::now())
            }
            Err(why) => Presence::Unknown(why),
        }
    }

    /// The run Job this process runs inside, named by the variable its launcher set.
    pub fn current(&self) -> Result<Option<Handle>, String> {
        let Some(name) = std::env::var_os(super::start::RUN_JOB_ENV) else {
            return Ok(None);
        };
        let name = name
            .into_string()
            .map_err(|_| "the run Job's name is not text".to_owned())?;
        let unit = Unit::enclosing_job(&name, crate::capabilities::Applied::not_asked())
            .map_err(|e| e.to_string())?;
        Ok(Some(unit.handle().clone()))
    }

    /// A run Job found by its name cannot be ended by another process: only its launcher holds
    /// a handle that ends it, so it is gone or it waits for its launcher.
    pub fn reopen(&self, handle: &Handle) -> Result<Reopened, String> {
        match self.presence(handle, None) {
            Presence::Absent => Ok(Reopened::Gone(self.kind().retirement())),
            Presence::Unknown(why) => Err(why),
            Presence::Present | Presence::Retiring => {
                Err("a run Job is ended only by its launcher, or by the kernel once it dies".into())
            }
        }
    }

    /// The kernel ends a run Job's processes when its launcher dies, so there is nothing to
    /// sweep: a sweep only waits for presence to say so.
    pub fn sweep(
        &self,
        handle: &Handle,
        supervisor: &Identity,
        ledger: Option<&Path>,
    ) -> Result<Swept, String> {
        let _ = (supervisor, ledger);
        match self.presence(handle, None) {
            Presence::Absent => Ok(Swept::Gone(self.kind().retirement())),
            Presence::Unknown(why) => Err(why),
            Presence::Present | Presence::Retiring => {
                Err("the kernel is still ending the run Job's processes".into())
            }
        }
    }

    pub fn sweepable(&self, handle: &Handle, supervisor: &Identity) -> Result<(), String> {
        let _ = supervisor;
        run_job(handle).map(|_| ())
    }

    /// The backend that names `handle`.
    pub fn naming(handle: &Handle) -> Result<Backend, String> {
        match handle {
            Handle::Job { .. } => Ok(Self::Job(Driver)),
            _ => Err("only a Job is named on this platform".into()),
        }
    }
}

/// Proving a launcher dead, which a sweep needs.
pub mod sweep {
    use fastgate_base::process::{Alive, Identity};

    /// Whether `who` is shown dead: its ID names no process born when it was.
    pub fn proved_dead(who: &Identity) -> Result<bool, String> {
        match who.alive() {
            Alive::Yes => Ok(false),
            Alive::No => Ok(true),
            Alive::Unknown(why) => Err(why),
        }
    }
}
