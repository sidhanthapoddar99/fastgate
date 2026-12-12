//! What the Job backend does with a unit: make it, start work in it, count its processes, end
//! them, and say how its commit cap acted. A unit this process made holds the Job's only handle,
//! so the kernel ends the Job's processes once the unit is dropped, on every return path.

use super::{CreateFault, Os, Unit};
use crate::capabilities::{CapEvent, Evidence, Kind, PeakKind, Proof};
use crate::isolation::handle::{Census, Handle};
use crate::isolation::job::evidence::{Ended, ViolationWatch};
use crate::isolation::job::held::Held;
use crate::isolation::job::os::{Asked, Job};
use crate::isolation::job::start::{JobChild, Plan, spawn, spawn_env};
use crate::isolation::job::{limits, run_job_name};
use crate::isolation::poll;
use crate::isolation::spec::{Level, UnitSpec};
use crate::isolation::stop::{StopSent, StopStep};
use fastgate_base::process::Identity;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The run Job a unit's commit cap belongs to, and the flags read from it so far.
#[derive(Debug, Clone)]
pub(in crate::isolation) struct RunWatch {
    job: Arc<Job>,
    watch: Arc<Mutex<ViolationWatch>>,
}

impl RunWatch {
    fn new(job: Arc<Job>) -> Self {
        Self {
            job,
            watch: Arc::default(),
        }
    }

    /// Reads the run Job's violation flags once, and gives the watch.
    fn sample(&self) -> Result<ViolationWatch, String> {
        let reached = self.job.reached().map_err(|e| e.to_string())?;
        let mut watch = self.watch.lock().unwrap_or_else(|p| p.into_inner());
        watch.note(Instant::now(), reached);
        Ok(watch.clone())
    }
}

/// A Job unit's own state.
#[derive(Debug)]
pub(in crate::isolation) struct JobUnit {
    job: Arc<Job>,
    /// Whether this process made the Job and holds its only handle.
    made: bool,
    run: Option<RunWatch>,
    started: Instant,
}

/// The label of a Job nested in the run Job `run` at `level`. Only a run Job is found by its
/// name, so a label never names a Job to open.
fn nested_label(run: &str, level: Level) -> String {
    match level {
        Level::Lease => run.to_owned(),
        Level::Target(t) => format!("{run}/t{t}"),
        Level::Part { target, part } => format!("{run}/t{target}p{part}"),
        Level::Case(c) => format!("{run}/c{c}"),
    }
}

fn random_nonce() -> Result<String, String> {
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).map_err(|e| e.to_string())?;
    let mut text = String::new();
    fastgate_base::hex::push(&mut text, nonce);
    Ok(text)
}

/// Makes the Job of `spec`: a named run Job at the lease level, else an unnamed Job inside
/// `parent`'s, which the kernel nests at its first process. `record` is given the unit's name
/// before anything can run in it.
pub(in crate::isolation) fn create_job(
    parent: Option<&Unit>,
    spec: &UnitSpec,
    record: &dyn Fn(&Handle) -> Result<(), String>,
) -> Result<Unit, CreateFault> {
    let parent = match (spec.name.level, parent) {
        (Level::Lease, _) => None,
        (
            _,
            Some(Unit {
                os: Os::Job(job),
                handle:
                    Handle::Job {
                        name,
                        launcher,
                        session,
                    },
                ..
            }),
        ) => Some((job, name, launcher, *session)),
        (_, _) => {
            return Err(CreateFault::Unsubmitted(
                "a target, part or case Job nests only in a Job unit".into(),
            ));
        }
    };
    let me = Identity::this().map_err(|e| CreateFault::Unsubmitted(e.to_string()))?;
    let session = crate::isolation::job::os::session().map_err(CreateFault::Unsubmitted)?;
    let name = match parent {
        None => Some(run_job_name(
            &spec.name.registration,
            &random_nonce().map_err(CreateFault::Unsubmitted)?,
        )),
        Some(_) => None,
    };
    let asked = Asked {
        memory: spec.memory,
        weight: spec.cpu.map(limits::weight),
    };
    let (job, read) = Job::create(name.as_deref(), asked)
        .map_err(|e| CreateFault::Unsubmitted(format!("the Job could not be made: {e}")))?;
    let job = Arc::new(job);
    let (handle, run) = match (name, parent) {
        (Some(name), _) => (
            Handle::Job {
                name,
                launcher: me,
                session,
            },
            Some(RunWatch::new(job.clone())),
        ),
        (None, Some((outer, name, launcher, session))) => (
            Handle::Job {
                name: nested_label(name, spec.name.level),
                launcher: launcher.clone(),
                session,
            },
            outer.run.clone(),
        ),
        (None, None) => unreachable!("a Job with no name nests in a parent"),
    };
    // Dropping the only handle ends the Job, so a refused record leaves nothing behind.
    record(&handle).map_err(CreateFault::Retired)?;
    if let Some(run) = &run {
        let _ = run.sample();
    }
    Ok(Unit {
        handle,
        applied: limits::applied(spec, &read),
        os: Os::Job(JobUnit {
            job,
            made: true,
            run,
            started: Instant::now(),
        }),
    })
}

impl Unit {
    /// The run Job this process was started in, found by `name`, whose launcher is this process's
    /// parent. The launcher holds the Job, so this process neither ends nor closes it.
    pub fn enclosing_job(name: &str, applied: crate::capabilities::Applied) -> io::Result<Self> {
        if !crate::isolation::job::is_run_job_name(name) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "no run Job name",
            ));
        }
        let job = Arc::new(Job::open(name).map_err(crate::isolation::job::os::os_error)?);
        if !job.holds_self()? {
            return Err(io::Error::other("this process is not in the named run Job"));
        }
        let launcher = Identity::parent()?
            .ok_or_else(|| io::Error::other("this process's launcher has exited"))?;
        let session = crate::isolation::job::os::session().map_err(io::Error::other)?;
        Ok(Self {
            handle: Handle::Job {
                name: name.to_owned(),
                launcher,
                session,
            },
            applied,
            os: Os::Job(JobUnit {
                run: Some(RunWatch::new(job.clone())),
                job,
                made: false,
                started: Instant::now(),
            }),
        })
    }

    fn job_unit(&self) -> &JobUnit {
        match &self.os {
            Os::Job(unit) => unit,
        }
    }

    /// Starts `plan` in this unit's Job, suspended until the returned process is released.
    pub fn spawn_job(&self, plan: &Plan<'_>) -> io::Result<Held> {
        let unit = self.job_unit();
        if !unit.made {
            return Err(io::Error::other(
                "work starts in a Job this process made, never in the run Job it runs inside",
            ));
        }
        spawn(&unit.job, plan).map(Held::new)
    }

    /// Starts `plan` in this unit's Job, suspended until resumed. With `outer`, the process is
    /// put in `outer`'s Job first, so this unit's Job nests in it at its first process; without,
    /// it nests in the Job this process runs in. With `inherit` off, the tool gets only the
    /// plan's variables.
    pub(crate) fn start_job(
        &self,
        outer: Option<&Unit>,
        plan: &Plan<'_>,
        inherit: bool,
        removed: &[&str],
    ) -> io::Result<JobChild> {
        let unit = self.job_unit();
        if !unit.made {
            return Err(io::Error::other(
                "work starts in a Job this process made, never in the run Job it runs inside",
            ));
        }
        match outer {
            Some(outer) => spawn_env(&[&outer.job_unit().job, &unit.job], plan, inherit, removed),
            None => spawn_env(&[&unit.job], plan, inherit, removed),
        }
    }

    /// How many processes the unit's Job and the Jobs nested in it hold now.
    pub(crate) fn active(&self) -> io::Result<u32> {
        self.job_unit().job.active()
    }

    /// Whether the unit holds a process now, from the kernel's count.
    pub fn census(&self) -> Census {
        match self.job_unit().job.active() {
            Ok(0) => Census::Empty(Proof::Kernel),
            Ok(count) => Census::Populated {
                members: Some(count),
            },
            Err(e) => Census::Unreadable(format!("the Job's processes could not be counted: {e}")),
        }
    }

    /// Ends every process of the unit. A Job has no polite stop. The run Job this process runs
    /// inside is ended by its launcher, never by this process.
    pub fn stop(&self, step: StopStep) -> Result<StopSent, String> {
        if step == StopStep::Polite {
            return Ok(StopSent::Unavailable {
                step,
                why: "a Job has no polite stop",
            });
        }
        let unit = self.job_unit();
        if !unit.made {
            return Err("this process runs inside the run Job; its launcher ends it".into());
        }
        unit.job.terminate().map_err(|e| e.to_string())?;
        Ok(StopSent::Sent(step))
    }

    /// Writes to `file` this process's proof that the unit's Job is empty, once the kernel counts
    /// no process in it. Only the process that made the Job and holds its only handle can prove
    /// that nothing will join it, so any other unit, or a Job that still holds a process, is an
    /// error and leaves no proof.
    pub fn note_empty(&self, file: &std::path::Path) -> Result<(), String> {
        let unit = self.job_unit();
        if !unit.made {
            return Err("only the process that made a Job can prove it empty".into());
        }
        match unit.job.active() {
            Ok(0) => {}
            Ok(n) => return Err(format!("the Job still holds {n} process(es)")),
            Err(e) => return Err(format!("the Job's processes could not be counted: {e}")),
        }
        let me = Identity::this().map_err(|e| format!("this process could not be named: {e}"))?;
        crate::isolation::job::emptied::write(file, &me)
    }

    /// Whether `who` is one of the unit's processes now.
    pub fn holds(&self, who: &Identity) -> io::Result<bool> {
        self.job_unit().job.contains(who)
    }

    /// The CPU time the unit's processes used, and the most commit they held at once.
    pub fn usage(&self) -> io::Result<(Duration, u64)> {
        let job = &self.job_unit().job;
        Ok((job.cpu()?, job.peak_commit()?))
    }

    /// What the unit showed about how it held and ended its work, once retired to `retirement`.
    pub fn seen(&self, retirement: Proof) -> Evidence {
        let unit = self.job_unit();
        let cap = match &unit.run {
            Some(run) => match run.sample() {
                Ok(watch) => watch.shown(unit.started, Instant::now(), Ended::Failed),
                Err(why) => CapEvent::Unknown(format!("the run's commit cap: {why}")),
            },
            None => CapEvent::Unknown("no run Job is known for this unit".into()),
        };
        Evidence {
            peak: PeakKind::Commit,
            polite_stop: Kind::Job.polite_stop(),
            escape: Kind::Job.escape(),
            retirement,
            cap,
            escaped: 0,
        }
    }

    pub(super) fn note_retire(&self) {}

    /// Ends a unit this process made and waits until the kernel counts no process in it.
    pub(super) fn close_job(&self) -> Result<(), String> {
        let unit = self.job_unit();
        if !unit.made {
            return Ok(());
        }
        unit.job.terminate().map_err(|e| e.to_string())?;
        let mut last = Ok(());
        let empty = poll::wait(Duration::from_secs(10), || match unit.job.active() {
            Ok(count) => count == 0,
            Err(e) => {
                last = Err(e.to_string());
                false
            }
        });
        if empty {
            return Ok(());
        }
        last.and(Err("the Job still held processes after it was ended".into()))
    }
}
