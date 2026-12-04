//! Hold the checkout while one worker in each lane runs and retires.

use super::{
    Admission, Lane, all_hit,
    capture::Captured,
    limits,
    plan::{Inputs, Mode, Selection},
    report::Report,
    reuse_switch::Reuse,
};
use crate::commands::{queue, run};
use crate::frame::spec::{Ctx, Failure};
use crate::runview::{self, Picked};
use clap::ArgMatches;
use fastgate_diag::{Diagnostic, codes};
use fastgate_git::Repo;
use fastgate_home::{Home, ProjectId, flock::FileLock};
use fastgate_queue::{
    Cap, Ended, Launch, Lease, Queue, RunId, Wait,
    launch::{Interrupt, StartWait},
};
use std::{
    fs::File,
    time::{Duration, Instant},
};

mod work;
#[cfg(test)]
mod sample_tests;
use work::Work;

pub(super) fn run(
    ctx: &Ctx<'_>,
    args: &ArgMatches,
    mode: &Mode<'_>,
    report: &mut Report,
) -> Result<Vec<Diagnostic>, Failure> {
    let start = Instant::now();
    let loaded = run::session_environment::load(args)?;
    let repo = Repo::open(&loaded.root)?;
    if let Some(worker) = &ctx.run_worker {
        // The supervisor holds the checkout lock for its lane workers.
        let selection = Selection::make(loaded, repo, mode, ctx.landing)?;
        return work(ctx, args, mode, worker, selection, report);
    }
    report.root = Some(loaded.root.clone());
    let located = fastgate_home::locate()?;
    let _foreground = if super::landing_idle(ctx.landing) {
        None
    } else {
        Some(Queue::enter_foreground_if_active(&located.path)?)
    };
    // Lock before any Git selection: a second gate in this checkout is refused before it selects,
    // and the lanes run the selection made under this lock.
    let checkout = run::ordinary_cache::checkout_lock(&repo.git_dir, true)
        .map_err(|error| fault(format!("the gate could not lock the checkout ({error})")))?;
    let start_and_lock = start.elapsed();
    let selection_started = Instant::now();
    let locked = Locked {
        selection: Selection::make(loaded, repo, mode, ctx.landing)?,
        _checkout: checkout,
        start_and_lock,
        selection_time: selection_started.elapsed(),
    };
    supervise(ctx, args, mode, &locked, report)
}

/// The supervisor's selection, made while it holds the checkout lock. The lock lives as long as
/// this value, so every lane of the gate runs against the selection made under it.
struct Locked {
    selection: Selection,
    _checkout: FileLock,
    start_and_lock: Duration,
    selection_time: Duration,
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
    let reuse = Reuse::decide(args, ctx.landing);
    report.root = Some(inputs.loaded.root.clone());
    report.base = inputs.base().map(str::to_owned);
    let mut machine = Machine::open(&inputs)?;
    let lane = Lane::from_worker(worker)?;
    let samples = lane_samples(worker)?;
    report.lane = Some(lane);
    let lease = machine
        .queue
        .enclosing_for_run(true)?
        .ok_or_else(|| fault("the gate worker has no verified lease"))?;
    report.lease = Some(lease.run().to_string());
    let cap = limits::read(args);
    let binding = limits::bind(
        reuse.bind(inputs.binding(tests.as_ref().ok())?),
        cap,
        ctx.landing,
    );
    verify_worker(
        &inputs,
        &machine,
        &lease,
        lane,
        worker,
        (binding, samples.as_ref()),
        cap,
    )?;
    let work = Work {
        ctx,
        args,
        mode,
        inputs: &inputs,
        home: &machine.home,
        project: &machine.project,
        queue: machine.queue,
        lease: &lease,
        reuse,
        samples: samples.as_ref(),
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
    (binding, samples): (String, Option<&all_hit::Samples>),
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
        || who.class != lane.scheduled_class(std::env::var_os("CTL_MERGE").is_some_and(|mode| mode == "1"))
        || !worker.matches(&lane_args(lane, binding, samples))
    {
        return Err(fault("the gate plan changed while waiting for its lease"));
    }
    Ok(())
}

fn lane_samples(worker: &crate::frame::WorkerPlan) -> Result<Option<all_hit::Samples>, Failure> {
    let crate::frame::WorkerPlan::Whole(args) = worker else {
        return Err(fault("the gate worker has no sampling plan"));
    };
    match args.as_slice() {
        [_, _] => Ok(None),
        [_, _, samples] => serde_json::from_str(samples)
            .map(Some)
            .map_err(|_| fault("the gate worker's sample selection is invalid")),
        _ => Err(fault("the gate worker's plan has an unexpected field")),
    }
}

fn lane_args(lane: Lane, binding: String, samples: Option<&all_hit::Samples>) -> Vec<String> {
    // The JSON plan is passed as one argument, with room below Linux's per-argument limit.
    const PLAN_BYTES: usize = 96 * 1024;
    let mut args = vec![lane.target().to_owned(), binding];
    if let Some(encoded) = samples.and_then(|samples| samples.encode_for(lane).ok()) {
        args.push(encoded);
        if serde_json::to_vec(&args).map_or(true, |plan| plan.len() > PLAN_BYTES) {
            args.pop();
        }
    }
    args
}

fn supervise(
    ctx: &Ctx<'_>,
    args: &ArgMatches,
    mode: &Mode<'_>,
    locked: &Locked,
    report: &mut Report,
) -> Result<Vec<Diagnostic>, Failure> {
    let inputs = &locked.selection.inputs;
    let reuse = Reuse::decide(args, ctx.landing);
    report.base = inputs.base().map(str::to_owned);
    let Machine {
        home,
        project,
        mut queue,
        mut warnings,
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
    let mut samples = None;
    if reuse == Reuse::On && coordinator.queue.launcher.is_none() {
        let probe = all_hit::Probe {
            args,
            mode,
            selection: &locked.selection,
            home: &home,
            project: &project,
            interrupt: &interrupt,
        };
        let mut phases = all_hit::Phases::default();
        phases.start_and_lock_ms = all_hit::millis(locked.start_and_lock);
        phases.git_selection_ms = all_hit::millis(locked.selection_time);
        if let Some((outcomes, sampled)) = probe.lookup(&mut phases)
            && !interrupt.requested()
            && Lane::ALL
                .iter()
                .all(|lane| lane_args(*lane, outcomes.binding.clone(), Some(&sampled)).len() == 3)
        {
            if sampled.is_empty() {
                probe.finish(outcomes, report, phases, |cancel| {
                    coordinator.hook(cancel, &mut warnings)
                });
                return Ok(warnings);
            }
            samples = Some(sampled);
        }
    }
    if interrupt.requested() {
        report.interrupt_worker();
        return Ok(warnings);
    }
    let warnings = start(
        &coordinator,
        locked,
        reuse,
        report,
        warnings,
        &interrupt,
        samples.as_ref(),
    )?;
    report.refresh_insights(&home, &project, &inputs.loaded);
    if reuse == Reuse::On && (report.ran_work() || report.segment_maintenance) {
        let _ = ctx
            .cache_activity
            .set(crate::commands::cache::Activity::after_gate(
                &home, &project, report.segment_maintenance,
            ));
    }
    Ok(warnings)
}

/// Run the edit lane, then the suite lane, each in its own grant, against the locked selection.
fn start(
    coordinator: &Coordinator<'_, '_>,
    locked: &Locked,
    reuse: Reuse,
    report: &mut Report,
    mut warnings: Vec<Diagnostic>,
    interrupt: &Interrupt,
    samples: Option<&all_hit::Samples>,
) -> Result<Vec<Diagnostic>, Failure> {
    let Selection { inputs, tests } = &locked.selection;
    let tests = tests.as_ref().ok();
    let binding = limits::bind(
        reuse.bind(inputs.binding(tests)?),
        coordinator.cap,
        coordinator.ctx.landing,
    );
    let empty = runview::named(&inputs.loaded, &[])?;
    for lane in Lane::ALL {
        if interrupt.requested() {
            report.interrupt_worker();
            break;
        }
        let picked = match lane {
            Lane::Edit => &empty,
            Lane::Suite => tests.unwrap_or(&empty),
        };
        coordinator.run_lane(
            lane,
            picked,
            (&binding, samples),
            interrupt,
            report,
            &mut warnings,
        )?;
        if report.stops() && !(coordinator.ctx.landing && report.exit() == 1) {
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
    fn hook(
        &self,
        interrupt: &Interrupt,
        warnings: &mut Vec<Diagnostic>,
    ) -> Result<Option<Lease>, Failure> {
        let loaded = &self.inputs.loaded;
        let picked = runview::named(loaded, &[])?;
        let id = RunId::generate();
        let admission = Admission {
            lane: Lane::Suite,
            cap: self.cap,
            landing: self.ctx.landing,
        };
        let mut request = run::gate_request(
            &self.queue,
            loaded,
            self.project,
            &picked,
            &id,
            admission,
            warnings,
        )?;
        request.target = "gate-check".into();
        let admitted = self.queue.admit_observed(
            request,
            Wait::Until(StartWait::deadline_after(fastgate_config::DEFAULT_TIMEOUT)?),
            interrupt,
            &mut |verdict| {
                self.ctx
                    .admission
                    .observe_in(&self.queue, &id, "gate-check", verdict)
            },
        );
        if interrupt.requested() {
            return Ok(None);
        }
        Ok(Some(admitted?))
    }

    fn run_lane(
        &self,
        lane: Lane,
        picked: &Picked,
        recipe: (&str, Option<&all_hit::Samples>),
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
            landing: self.ctx.landing,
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
        launch_lane(&mut lease, lane, recipe, timeout, interrupt, report)
    }
}

fn launch_lane(
    lease: &mut Lease,
    lane: Lane,
    (binding, samples): (&str, Option<&all_hit::Samples>),
    timeout: Duration,
    interrupt: &Interrupt,
    report: &mut Report,
) -> Result<(), Failure> {
    let capture = rustix::fs::memfd_create(c"fastgate-ladder", rustix::fs::MemfdFlags::CLOEXEC)
        .map(File::from)
        .map_err(io_fault)?;
    let writer = capture.try_clone().map_err(io_fault)?;
    let mut argv =
        crate::frame::worker_args(&lane_args(lane, binding.into(), samples)).map_err(io_fault)?;
    argv.splice(1..1, super::git_target::handoff_args());
    let launched = lease
        .launch_gate_observed(&argv, StartWait::For(timeout), interrupt, |command| {
            command.stdout(writer).stderr(std::process::Stdio::null());
        })
        .and_then(|launch| match launch {
            Launch::Started(started) => started.wait_observed(interrupt, |_| {}).map(Some),
            Launch::Cancelled => Ok(None),
        });
    settle(report, lane, capture, launched, interrupt, lease.memory())
}

fn settle(
    report: &mut Report,
    lane: Lane,
    capture: File,
    launched: fastgate_diag::Result<Option<fastgate_queue::Finished>>,
    interrupt: &Interrupt,
    grant: u64,
) -> Result<(), Failure> {
    if interrupt.requested() {
        if let Ok(captured) = Captured::read(capture) {
            captured.recover(report, lane);
        }
        report.interrupt_worker();
        if let Err(error) = launched {
            report.add([(*error).note("the interrupted gate worker's retirement was not proved")]);
        }
        return Ok(());
    }
    let finished = launched?
        .filter(|finished| finished.left == 0)
        .ok_or_else(|| fault("the gate worker's retirement could not be proved"))?;
    let Ended::Exited(status) = finished.ended else {
        return Err(fault(format!(
            "the gate worker did not settle ({:?})",
            finished.ended
        )));
    };
    let exit = status.code().and_then(|code| u8::try_from(code).ok());
    let Some(exit @ (0 | 1 | 3 | 130)) = exit else {
        return Err(fault(format!("the gate worker did not settle ({status})")));
    };
    report.complete_lane(Captured::read(capture)?.final_report()?, lane, exit)?;
    report.observe_insight_memory(lane, grant, &finished);
    if interrupt.requested() && exit != 130 {
        report.interrupt_worker();
    }
    Ok(())
}

pub(super) fn fault(why: impl Into<String>) -> Failure {
    Diagnostic::error(&codes::queue::COMMAND_NOT_RUN, why).into()
}

pub(super) fn io_fault(why: impl std::fmt::Display) -> Failure {
    fault(format!("the gate worker report could not settle ({why})"))
}
