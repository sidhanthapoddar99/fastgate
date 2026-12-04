//! Hold the checkout while one worker in each lane runs and retires.

use super::{
    Admission, Lane, limits,
    plan::{Inputs, Mode, Selection},
    report::Report,
};
use crate::commands::{queue, run};
use crate::frame::spec::{Ctx, Failure};
use crate::runview::{self, Picked};
use clap::ArgMatches;
use fastgate_diag::{Diagnostic, codes};
use fastgate_git::Repo;
use fastgate_home::{Home, ProjectId, flock::FileLock};
use fastgate_queue::{
    Cap, Launch, Lease, Queue, RunId, Wait,
    launch::{Interrupt, StartWait},
};
use std::{fs::File, time::Duration};

mod settle;
mod work;
use work::Work;

pub(super) fn run(
    ctx: &Ctx<'_>,
    args: &ArgMatches,
    mode: &Mode<'_>,
    report: &mut Report,
) -> Result<Vec<Diagnostic>, Failure> {
    let loaded = run::session_environment::load(args)?;
    let repo = Repo::open(&loaded.root)?;
    if let Some(worker) = &ctx.run_worker {
        // The supervisor holds the checkout lock for its lane workers.
        let selection = Selection::make(loaded, repo, mode)?;
        return work(ctx, args, mode, worker, selection, report);
    }
    report.root = Some(loaded.root.clone());
    let located = fastgate_home::locate()?;
    let _foreground = Queue::enter_foreground_if_active(&located.path)?;
    // Lock before any Git selection: a second gate in this checkout is refused before it selects,
    // and the lanes run the selection made under this lock.
    let checkout = run::ordinary_cache::checkout_lock(&repo.git_dir, true)
        .map_err(|error| fault(format!("the gate could not lock the checkout ({error})")))?;
    let selection = Selection::make(loaded, repo, mode)?;
    let locked = Locked {
        selection,
        _checkout: checkout,
    };
    supervise(ctx, args, mode, &locked, report)
}

/// The supervisor's selection, made while it holds the checkout lock. The lock lives as long as
/// this value, so every lane of the gate runs against the selection made under it.
struct Locked {
    selection: Selection,
    _checkout: FileLock,
}

/// What both roles open after their selection: the home, the project, and the machine queue,
/// which must be able to start each lane in its own user systemd scope.
struct Machine {
    home: Home,
    project: ProjectId,
    queue: Queue,
    warnings: Vec<Diagnostic>,
}

impl Machine {
    fn open(inputs: &Inputs) -> Result<Self, Failure> {
        let home = Home::open(&fastgate_home::locate()?)?;
        let project = runview::project_id_with(&inputs.loaded, || Ok(inputs.repo.common_dir()?))?;
        let (queue, warnings) = queue::open_for(&home)?;
        if !queue.scopes || !fastgate_queue::scope::available() {
            return Err(fault("the ladder needs a user systemd scope"));
        }
        Ok(Self {
            home,
            project,
            queue,
            warnings,
        })
    }
}

fn work(
    ctx: &Ctx<'_>,
    args: &ArgMatches,
    mode: &Mode<'_>,
    worker: &crate::frame::WorkerPlan,
    selection: Selection,
    report: &mut Report,
) -> Result<Vec<Diagnostic>, Failure> {
    let Selection { inputs, tests } = selection;
    report.root = Some(inputs.loaded.root.clone());
    report.base = inputs.base().map(str::to_owned);
    let mut machine = Machine::open(&inputs)?;
    let lane = Lane::from_worker(worker, mode)?;
    report.lane = Some(lane);
    let lease = machine
        .queue
        .enclosing_for_run(true)?
        .ok_or_else(|| fault("the gate worker has no verified lease"))?;
    report.lease = Some(lease.run().to_string());
    let cap = limits::read(args);
    let binding = limits::bind(inputs.binding(tests.as_ref().ok())?, cap);
    verify_worker(&inputs, &machine, &lease, lane, worker, binding, cap)?;
    let work = Work {
        ctx,
        args,
        mode,
        inputs: &inputs,
        home: &machine.home,
        project: &machine.project,
        queue: machine.queue,
        lease: &lease,
    };
    work.run_lane(lane, tests, report)?;
    Ok(machine.warnings)
}

fn verify_worker(
    inputs: &Inputs,
    machine: &Machine,
    lease: &Lease,
    lane: Lane,
    worker: &crate::frame::WorkerPlan,
    binding: String,
    ceiling: Cap,
) -> Result<(), Failure> {
    let (cap, checkout) = queue::project::caps(&machine.queue, &inputs.loaded, &mut Vec::new())?;
    lease.verify_share(
        machine.project.as_str(),
        &inputs.repo.top,
        cap,
        checkout.strictest(ceiling),
    )?;
    let who = &lease.record().ticket.who;
    if who.target != lane.target()
        || who.class != lane.class()
        || !worker.matches(&lane_args(lane, binding))
    {
        return Err(fault("the gate plan changed while waiting for its lease"));
    }
    Ok(())
}

fn lane_args(lane: Lane, binding: String) -> Vec<String> {
    vec![lane.target().to_owned(), binding]
}

fn supervise(
    ctx: &Ctx<'_>,
    args: &ArgMatches,
    mode: &Mode<'_>,
    locked: &Locked,
    report: &mut Report,
) -> Result<Vec<Diagnostic>, Failure> {
    let inputs = &locked.selection.inputs;
    report.base = inputs.base().map(str::to_owned);
    let Machine {
        home,
        project,
        mut queue,
        warnings,
    } = Machine::open(inputs)?;
    if queue.enclosing_for_run(false)?.is_some() || queue.child_memory_budget().is_some() {
        return Err(fault("a gate needs its own machine admission"));
    }
    queue.disk_paths.push(inputs.loaded.root.clone());
    let coordinator = Coordinator {
        ctx,
        inputs,
        project: &project,
        queue,
        cap: limits::read(args),
    };
    let interrupt = Interrupt::catch().map_err(io_fault)?;
    if interrupt.requested() {
        report.interrupt_worker();
        return Ok(warnings);
    }
    let warnings = start(&coordinator, locked, mode, report, warnings, &interrupt)?;
    report.refresh_insights(&home, &project, &inputs.loaded);
    Ok(warnings)
}

/// Run the edit lane, then the suite lane, each in its own grant, against the locked selection.
fn start(
    coordinator: &Coordinator<'_, '_>,
    locked: &Locked,
    mode: &Mode<'_>,
    report: &mut Report,
    mut warnings: Vec<Diagnostic>,
    interrupt: &Interrupt,
) -> Result<Vec<Diagnostic>, Failure> {
    let Selection { inputs, tests } = &locked.selection;
    let tests = tests.as_ref().ok();
    let binding = limits::bind(inputs.binding(tests)?, coordinator.cap);
    let empty = runview::named(&inputs.loaded, &[])?;
    for &lane in Lane::selected(mode) {
        if interrupt.requested() {
            report.interrupt_worker();
            break;
        }
        let picked = match lane {
            Lane::Edit => &empty,
            Lane::Suite | Lane::Test => tests.unwrap_or(&empty),
        };
        coordinator.run_lane(lane, picked, &binding, interrupt, report, &mut warnings)?;
        if report.stops_after_lane(lane) {
            break;
        }
    }
    Ok(warnings)
}

struct Coordinator<'a, 'b> {
    ctx: &'a Ctx<'b>,
    inputs: &'a Inputs,
    project: &'a ProjectId,
    queue: Queue,
    cap: Cap,
}

impl Coordinator<'_, '_> {
    fn run_lane(
        &self,
        lane: Lane,
        picked: &Picked,
        binding: &str,
        interrupt: &Interrupt,
        report: &mut Report,
        warnings: &mut Vec<Diagnostic>,
    ) -> Result<(), Failure> {
        let loaded = &self.inputs.loaded;
        let queue = &self.queue;
        let id = RunId::generate();
        let admission = Admission {
            lane,
            cap: self.cap,
        };
        let request = run::gate_request(
            queue,
            loaded,
            self.project,
            picked,
            &id,
            admission,
            warnings,
        )?;
        let timeout = fastgate_run::session::start_budget(&loaded.config, &picked.targets);
        let admitted = queue.admit_observed(
            request,
            Wait::Until(StartWait::deadline_after(timeout)?),
            interrupt,
            &mut |verdict| {
                self.ctx
                    .admission
                    .observe_in(queue, &id, lane.target(), verdict)
            },
        );
        if interrupt.requested() {
            report.interrupt_worker();
            return Ok(());
        }
        let mut lease = admitted?;
        report.lease = Some(id.to_string());
        launch_lane(&mut lease, lane, binding, timeout, interrupt, report)
    }
}

fn launch_lane(
    lease: &mut Lease,
    lane: Lane,
    binding: &str,
    timeout: Duration,
    interrupt: &Interrupt,
    report: &mut Report,
) -> Result<(), Failure> {
    let capture = rustix::fs::memfd_create(c"fastgate-ladder", rustix::fs::MemfdFlags::CLOEXEC)
        .map(File::from)
        .map_err(io_fault)?;
    let writer = capture.try_clone().map_err(io_fault)?;
    let mut argv = crate::frame::worker_args(&lane_args(lane, binding.into())).map_err(io_fault)?;
    argv.splice(1..1, super::git_target::handoff_args());
    let launched = lease
        .launch_gate_observed(&argv, StartWait::For(timeout), interrupt, |command| {
            command.stdout(writer).stderr(std::process::Stdio::null());
        })
        .and_then(|launch| match launch {
            Launch::Started(started) => started.wait_observed(interrupt, |_| {}).map(Some),
            Launch::Cancelled => Ok(None),
        });
    settle::settle(report, lane, capture, launched, interrupt, lease.memory())
}

pub(super) fn fault(why: impl Into<String>) -> Failure {
    Diagnostic::error(&codes::queue::COMMAND_NOT_RUN, why).into()
}

pub(super) fn io_fault(why: impl std::fmt::Display) -> Failure {
    fault(format!("the gate worker report could not settle ({why})"))
}
