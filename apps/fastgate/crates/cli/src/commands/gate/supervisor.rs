//! Hold the checkout while one worker in each lane runs and retires.

use super::{
    Admission, Lane,
    capture::{self, Captured},
    check_hook,
    limits,
    plan::{Inputs, Mode, Selection},
    report::{Report, Row, Status},
    reuse_switch::Reuse,
};
use crate::commands::{
    check,
    native_check::{self, Kind},
    queue, run,
};
use crate::frame::spec::{Ctx, Failure, Outcome};
use crate::runview::{self, EmptyPlan, Picked};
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
        let selection = Selection::make(loaded, repo, mode, ctx.landing)?;
        return work(ctx, args, mode, worker, selection, report);
    }
    report.root = Some(loaded.root.clone());
    // Lock before any Git selection: a second gate in this checkout is refused before it selects,
    // and the lanes run the selection made under this lock.
    let checkout = run::ordinary_cache::checkout_lock(&repo.git_dir, true)
        .map_err(|error| fault(format!("the gate could not lock the checkout ({error})")))?;
    let locked = Locked {
        selection: Selection::make(loaded, repo, mode, ctx.landing)?,
        _checkout: checkout,
    };
    supervise(ctx, args, &locked, report)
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
    let reuse = Reuse::decide(args, ctx.landing);
    report.root = Some(inputs.loaded.root.clone());
    report.base = inputs.base().map(str::to_owned);
    let mut machine = Machine::open(&inputs)?;
    let lane = Lane::from_worker(worker)?;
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
        reuse,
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
        || !worker.matches(&[lane.target().to_owned(), binding])
    {
        return Err(fault("the gate plan changed while waiting for its lease"));
    }
    Ok(())
}

fn supervise(
    ctx: &Ctx<'_>,
    args: &ArgMatches,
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
    let warnings = start(&coordinator, locked, reuse, report, warnings)?;
    report.refresh_insights(&home, &project, &inputs.loaded);
    if reuse == Reuse::On && report.ran_work() {
        let _ = ctx
            .cache_activity
            .set(crate::commands::cache::Activity::after_gate(
                &home, &project,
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
) -> Result<Vec<Diagnostic>, Failure> {
    let Selection { inputs, tests } = &locked.selection;
    let tests = tests.as_ref().ok();
    let binding = limits::bind(
        reuse.bind(inputs.binding(tests)?),
        coordinator.cap,
        coordinator.ctx.landing,
    );
    let empty = runview::named(&inputs.loaded, &[])?;
    let interrupt = Interrupt::catch().map_err(io_fault)?;
    for lane in Lane::ALL {
        if interrupt.requested() {
            report.interrupt_worker();
            break;
        }
        let picked = match lane {
            Lane::Edit => &empty,
            Lane::Suite => tests.unwrap_or(&empty),
        };
        coordinator.run_lane(lane, picked, &binding, &interrupt, report, &mut warnings)?;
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
            landing: self.ctx.landing,
        };
        let request =
            run::gate_request(queue, loaded, self.project, picked, &id, admission, warnings)?;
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
    let mut argv = crate::frame::worker_args(&[lane.target(), binding]).map_err(io_fault)?;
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

struct Work<'a, 'b> {
    ctx: &'a Ctx<'a>,
    args: &'a ArgMatches,
    mode: &'a Mode<'b>,
    inputs: &'a Inputs,
    home: &'a Home,
    project: &'a ProjectId,
    queue: Queue,
    lease: &'a Lease,
    reuse: Reuse,
}

impl Work<'_, '_> {
    fn run_lane(
        &self,
        lane: Lane,
        tests: Result<Picked, Failure>,
        report: &mut Report,
    ) -> Result<(), Failure> {
        let interrupt = Interrupt::catch().map_err(io_fault)?;
        let bypass = self.reuse.bypass();
        let mut tests = Some(tests);
        for index in lane.rungs() {
            let start = Instant::now();
            let row = if interrupt.requested() {
                Row::new(Status::Interrupted, Duration::ZERO, None, String::new())
            } else {
                let (name, outcome) = match index {
                    0 => ("lint", self.native(Kind::Lint, bypass)),
                    1 => ("typecheck", self.native(Kind::Typecheck, bypass)),
                    2 => (
                        "run",
                        self.test(tests.take().expect("one test rung"), bypass, &mut report.leaf_insight_memory),
                    ),
                    _ => ("check", self.check()),
                };
                Row::outcome(name, outcome, start.elapsed())
            };
            let stop = row.status.stops();
            report.rungs[index] = row;
            capture::checkpoint(report, index)?;
            if stop {
                return Ok(());
            }
        }
        Ok(())
    }

    fn check(&self) -> Result<Outcome, Failure> {
        let current = crate::selection::load(self.args)?;
        let initial = &self.inputs.loaded;
        if current.root != initial.root
            || current.project != initial.project
            || current.consulted_files != initial.consulted_files
        {
            return Err(fault("the gate config changed while the ladder ran"));
        }
        let outcome = check::gate(&current, &self.inputs.repo.tracked()?);
        if outcome.exit_code(true) != 0 {
            return Ok(outcome);
        }
        check_hook::run(
            outcome,
            &current,
            self.lease,
            self.mode,
            self.inputs.base(),
            &self.queue.store.output_path(self.lease.run()),
        )
    }

    fn native(&self, kind: Kind, bypass: Option<&'static str>) -> Result<Outcome, Failure> {
        let pick = self.inputs.native(kind)?;
        native_check::borrowed(
            self.mode.reference().unwrap_or("all"),
            &self.inputs.loaded,
            &self.inputs.repo,
            &pick,
            (self.lease, self.home, self.project),
            bypass,
            || {
                let current = Inputs::load(self.args, self.mode)?;
                let pick = current.native(kind)?;
                Ok((current.loaded, current.repo, pick))
            },
        )
    }

    fn test(
        &self,
        picked: Result<Picked, Failure>,
        bypass: Option<&'static str>,
        memory: &mut Vec<fastgate_status::insights::MemorySample>,
    ) -> Result<Outcome, Failure> {
        let picked = picked?;
        match runview::nothing_to_run(&picked) {
            Some(EmptyPlan::IgnoredChanges | EmptyPlan::NothingChanged) => {
                Ok(Outcome::new().field("outcome", "no-work"))
            }
            Some(EmptyPlan::NoTargets) => {
                Err(fault("the changes selected no runnable test target"))
            }
            None => {
                let receipts = std::sync::Mutex::new(Vec::new());
                let ctx = Ctx { insight_receipts: Some(&receipts), ..self.ctx.clone() };
                let outcome = run::gate_tests(
                    &ctx,
                    self.args,
                    &self.inputs.loaded,
                    &picked,
                    self.home,
                    self.project,
                    self.queue.clone(),
                    self.lease,
                    bypass,
                )?;
                *memory = receipts.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner);
                Ok(outcome)
            }
        }
    }
}

pub(super) fn fault(why: impl Into<String>) -> Failure {
    Diagnostic::error(&codes::queue::COMMAND_NOT_RUN, why).into()
}

pub(super) fn io_fault(why: impl std::fmt::Display) -> Failure {
    fault(format!("the gate worker report could not settle ({why})"))
}
