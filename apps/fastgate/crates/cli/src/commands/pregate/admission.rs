//! Submit one speculative queue job and revoke it when an edit invalidates its snapshot.

use super::{
    APPROVED, Job, MAX_JOB, REQUEST, WORKER, fault,
    watch::{Edits, Watcher},
};
use crate::frame::spec::Failure;
use fastgate_config::Loaded;
use fastgate_home::ProjectId;
use fastgate_queue::{
    Ask, Class, Ended, Finished, Launch, Lease, Priority, Queue, Request, RunId, Wait,
    launch::{Interrupt, StartWait},
};
use fastgate_status::insights::speculation::Telemetry;
use std::{
    ffi::OsString,
    io::{self, Read, Write},
    os::{fd::OwnedFd, unix::net::UnixStream},
    process::Stdio,
    time::{Duration, Instant},
};

const LIMIT: Duration = Duration::from_secs(90);
const BUSY_TICK: Duration = Duration::from_millis(15);

#[allow(clippy::too_many_arguments)]
pub(super) fn run(
    queue: &Queue,
    interrupt: &Interrupt,
    loaded: &Loaded,
    project: &ProjectId,
    job: &Job,
    watcher: &mut Watcher,
    edits: &Edits,
    telemetry: Option<&mut Telemetry>,
) -> Result<bool, Failure> {
    let args = args(job)?;
    let request = request(queue, loaded, project, job)?;
    let lease = queue.admit_independent(request, Wait::No)?;
    let result = observe_launch(queue, interrupt, loaded, lease, &args, |controller| {
        watcher.current(edits, Instant::now()).unwrap_or(false)
            && approve(controller, watcher, edits)
    })?;
    if let Some(telemetry) = telemetry {
        let cpu = result
            .as_ref()
            .and_then(|run| run.measured)
            .and_then(|measured| measured.cpu_usec);
        telemetry.record_run(project, cpu);
        let _ = telemetry.tick();
    }
    Ok(result.is_some_and(|run| {
        run.left == 0 && matches!(run.ended, Ended::Exited(exit) if exit.success())
    }))
}

fn observe_launch(
    queue: &Queue,
    interrupt: &Interrupt,
    loaded: &Loaded,
    mut lease: Lease,
    args: &[OsString],
    mut current: impl FnMut(&mut UnixStream) -> bool,
) -> Result<Option<Finished>, Failure> {
    let registration = lease.registration();
    let (mut controller, worker) = UnixStream::pair().map_err(channel_error)?;
    controller.set_nonblocking(true).map_err(channel_error)?;
    let input = worker.try_clone().map_err(channel_error)?;
    let deadline = Instant::now();
    let stop = Interrupt::manual();
    std::thread::scope(|scope| {
        let job_interrupt = &stop;
        let wait = std::thread::Builder::new()
            .spawn_scoped(scope, move || {
                launch(&mut lease, job_interrupt, loaded, args, input, worker)
            })
            .map_err(channel_error)?;
        while !wait.is_finished() {
            if interrupt.requested() || deadline.elapsed() >= LIMIT || !current(&mut controller) {
                // Release a child waiting for the publication answer even if retirement fails.
                stop.request();
                let _ = controller.shutdown(std::net::Shutdown::Both);
                let _ = queue.stop_speculative(&registration);
                break;
            }
            std::thread::sleep(BUSY_TICK);
        }
        wait.join()
            .map_err(|_| fault("the speculative worker supervisor stopped"))?
            .map_err(Failure::from)
    })
}

fn request(
    queue: &Queue,
    loaded: &Loaded,
    project: &ProjectId,
    job: &Job,
) -> Result<Request, Failure> {
    let (cap, checkout_cap) =
        crate::commands::queue::project::caps(queue, loaded, &mut Vec::new())?;
    let memory = if matches!(job, Job::Typecheck(_))
        || loaded
            .config
            .checks
            .get(job.name())
            .is_some_and(|unit| unit.unit.tool == fastgate_lint::Tool::Clippy)
    {
        4 << 30
    } else {
        1 << 30
    };
    let threads_min = match job {
        Job::Files(files) => loaded
            .config
            .runs
            .get(&files.target)
            .and_then(|run| run.kind.command_width())
            .unwrap_or(1),
        Job::Lint(_) | Job::Typecheck(_) => 1,
    };
    let budget = queue.limits.budget(&queue.machine()?)?;
    let cap_memory = cap.strictest(checkout_cap).resolved(&budget).memory;
    let memory = memory.min(cap_memory.unwrap_or(u64::MAX));
    Ok(Request {
        run: RunId::generate(),
        project: project.as_str().to_owned(),
        worktree: loaded.root.clone(),
        target: job.name().into(),
        class: Class::Speculative,
        priority: Priority::Normal,
        cap,
        expected_ms: None,
        checkout_cap,
        ask: Ask {
            threads_min,
            threads_max: 2,
            memory,
            temp: None,
            slots: Default::default(),
            locks: Default::default(),
            alone: false,
        },
    })
}

fn args(job: &Job) -> Result<Vec<OsString>, Failure> {
    let packed = serde_json::to_string(job).map_err(|why| fault(why.to_string()))?;
    if packed.len() > MAX_JOB {
        return Err(fault("the speculative target assignment is too large").into());
    }
    let executable = std::env::current_exe().map_err(channel_error)?;
    Ok(vec![
        executable.into_os_string(),
        WORKER.into(),
        packed.into(),
    ])
}

fn launch(
    lease: &mut Lease,
    interrupt: &Interrupt,
    loaded: &Loaded,
    args: &[OsString],
    input: UnixStream,
    worker: UnixStream,
) -> fastgate_diag::Result<Option<Finished>> {
    let launch = lease.launch_observed(args, StartWait::For(LIMIT), interrupt, |command| {
        for (name, _) in std::env::vars_os() {
            if fastgate_config::session_environment::strips(&name, &loaded.config.strip_session_env)
            {
                command.env_remove(name);
            }
        }
        command
            .stdin(Stdio::from(OwnedFd::from(input)))
            .stdout(Stdio::from(OwnedFd::from(worker)))
            .stderr(Stdio::null());
    })?;
    match launch {
        Launch::Started(started) => started.wait_observed(interrupt, |_| {}).map(Some),
        Launch::Cancelled => Ok(None),
    }
}

fn approve(controller: &mut UnixStream, watcher: &mut Watcher, edits: &Edits) -> bool {
    let mut request = [0];
    match controller.read(&mut request) {
        Ok(0) => true,
        Ok(1) if request == [REQUEST] => {
            watcher.recheck(edits, Instant::now()).unwrap_or(false)
                && controller.write_all(&[APPROVED]).is_ok()
        }
        Ok(_) => false,
        Err(why)
            if matches!(
                why.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            ) =>
        {
            true
        }
        Err(_) => false,
    }
}

fn channel_error(why: io::Error) -> Failure {
    fault(format!("the idle worker communication failed ({why})")).into()
}
