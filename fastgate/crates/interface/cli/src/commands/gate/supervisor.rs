//! Hold the checkout while the gate worker runs and retires.

use super::{
    Admission, TARGET,
    ground::Ground,
    limits,
    plan::{Inputs, Mode, Selection},
    report::{Kept, Report},
};
use crate::commands::cache::daily::{AfterAnswer, make_room};
use crate::commands::{open_ends, queue, run};
use crate::frame::spec::{Ctx, Failure};
use crate::runview::{self, Picked};
use clap::ArgMatches;
use fastgate_base::RunId;
use fastgate_diag::Diagnostic;
use fastgate_exec::process::guard::Guard;
use fastgate_queue::history::{MeasuredRun, WorkloadHistory};
use fastgate_queue::{
    Finished, Lease, Queue,
    launch::{Interrupt, Role, StartWait},
};
use fastgate_schedule::{Cap, Class, Request, Wait};
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::git::Repo;
use std::collections::BTreeSet;
use std::io::Write;
use std::time::Duration;

mod look;
mod settle;
mod work;
pub(super) use crate::commands::run::fault;
use work::Work;

pub(super) fn run(
    ctx: &Ctx<'_>,
    args: &ArgMatches,
    mode: &Mode<'_>,
    report: &mut Report,
) -> Result<Vec<Diagnostic>, Failure> {
    if ctx.run_worker.is_some() {
        crate::frame::worker::receive_known(0);
    }
    let loaded = run::session_environment::load(args)?;
    let repo = Repo::open_kept(&loaded.root)?;
    let sight = crate::frame::WorkerPlan::sight(ctx.run_worker.as_ref());
    if let Some(worker) = &ctx.run_worker {
        // The supervisor holds the checkout lock for its worker, so these looks are under it.
        let ground = Ground::take_again(&loaded, &repo, worker.files())?;
        super::exact::check(args, &repo, &loaded)?;
        let selection = Selection::make(loaded, repo, mode, sight)?;
        return work(ctx, (args, mode), worker, (selection, ground), report);
    }
    report.root = Some(loaded.root.clone());
    // Lock before any Git selection: a second gate in this checkout is refused before it selects,
    // and the worker runs the selection made under this lock.
    let _checkout = fastgate_store::checkout_lock::exclusive(&repo.git_dir)
        .map_err(|error| fault(format!("the gate could not lock the checkout ({error})")))?;
    let mut round = selected(ctx, (args, mode), (loaded, repo), None, report)?;
    loop {
        let lease = match round {
            Round::Ended(warnings) => return Ok(warnings),
            Round::Again(lease) => lease,
        };
        let loaded = run::session_environment::load(args)?;
        let repo = Repo::open_kept(&loaded.root)?;
        round = selected(ctx, (args, mode), (loaded, repo), Some(*lease), report)?;
    }
}

/// How a gate ended that selected its work once.
enum Round {
    Ended(Vec<Diagnostic>),
    /// A file moved while it waited in the queue. No part of it stands on anything yet, so it can
    /// begin again, with the grant that it waited for.
    Again(Box<Lease>),
}

/// Selects the gate's work from the files as they are now, and supervises it. `held` is the grant of
/// a round before this one.
fn selected(
    ctx: &Ctx<'_>,
    (args, mode): (&ArgMatches, &Mode<'_>),
    (loaded, repo): (fastgate_workspace::config::Loaded, Repo),
    held: Option<Lease>,
    report: &mut Report,
) -> Result<Round, Failure> {
    let ground = Ground::take(&loaded, &repo)?;
    super::exact::check(args, &repo, &loaded)?;
    let local = super::exact::local_changes(args, &loaded);
    let sight = crate::frame::WorkerPlan::sight(None);
    let selection = Selection::make(loaded, repo, mode, sight)?;
    let blind = ground.blind();
    let round = supervise(ctx, (args, mode), (&selection, ground), held, report)?;
    let Round::Ended(mut warnings) = round else {
        return Ok(round);
    };
    warnings.extend(blind.into_iter().chain(local));
    // Under the lock and before the last look at the commit, so it is the tree the rungs saw.
    report.judge_packages();
    report.exact = super::exact::confirm(args, &selection.inputs.repo)?;
    Ok(Round::Ended(warnings))
}

/// What both roles open after their selection: the home, the project, and the machine queue,
/// which starts the worker in its own user systemd scope.
struct Machine {
    home: Home,
    project: ProjectId,
    queue: Queue,
    warnings: Vec<Diagnostic>,
}

impl Machine {
    fn open(inputs: &Inputs) -> Result<Self, Failure> {
        let home = Home::open(&fastgate_store::locate()?)?;
        let project = runview::project_id_with(&inputs.loaded, || Ok(inputs.repo.common_dir()?))?;
        let queue = queue::open_for(&home, &inputs.loaded.reserve)?;
        let warnings = Vec::new();
        // The gate's memory high line needs a memory cap whatever the guard says, so the guard
        // is not read here.
        let declared = fastgate_exec::isolation::host::declared(queue.scopes);
        let asked = fastgate_exec::capabilities::Asked::MemorySoft;
        if fastgate_exec::capabilities::plan(&declared, &asked, Guard::Required).is_err() {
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
    (args, mode): (&ArgMatches, &Mode<'_>),
    worker: &crate::frame::WorkerPlan,
    (selection, ground): (Selection, Ground),
    report: &mut Report,
) -> Result<Vec<Diagnostic>, Failure> {
    let Selection { inputs, tests } = selection;
    report.root = Some(inputs.loaded.root.clone());
    report.base = inputs.base().map(str::to_owned);
    let mut machine = Machine::open(&inputs)?;
    let lease = machine
        .queue
        .enclosing_for_run(true)?
        .ok_or_else(|| fault("the gate worker has no verified lease"))?;
    report.lease = Some(lease.run().to_string());
    let cap = limits::read(args);
    let binding = inputs.binding(tests.as_ref().ok())?;
    let answered = worker.answered();
    verify_worker(
        &inputs,
        &machine,
        &lease,
        worker,
        limits::bind(&binding, mode, cap),
        cap,
    )?;
    let work = Work {
        ctx,
        args,
        mode,
        inputs: &inputs,
        home: &machine.home,
        project: &machine.project,
        queue: &machine.queue,
        run: lease.run(),
        lease: Some(&lease),
        answered: &answered,
        // The binding holds the selection, and only the look at the files says whether one that
        // the supervisor read a pass for is another since.
        answers_hold: worker.files() == ground.began(),
        drawn: &worker.drawn(),
    };
    work.run(&lease, tests, ground, report)?;
    Ok(machine.warnings)
}

fn verify_worker(
    inputs: &Inputs,
    machine: &Machine,
    lease: &Lease,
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
    if who.target != TARGET
        || who.class != Class::Suite
        || !matches!(worker, crate::frame::WorkerPlan::Gate { binding: expected, .. } if *expected == binding)
    {
        return Err(fault("the gate plan changed while waiting for its lease"));
    }
    Ok(())
}

fn supervise(
    ctx: &Ctx<'_>,
    (args, mode): (&ArgMatches, &Mode<'_>),
    (selection, ground): (&Selection, Ground),
    held: Option<Lease>,
    report: &mut Report,
) -> Result<Round, Failure> {
    let inputs = &selection.inputs;
    report.base = inputs.base().map(str::to_owned);
    let Machine {
        home,
        project,
        mut queue,
        mut warnings,
    } = Machine::open(inputs)?;
    report.origin = Some(runview::costs::Origin {
        home: home.clone(),
        project: project.clone(),
        root: inputs.loaded.root.clone(),
        commit: inputs.head().ok().flatten().map(str::to_owned),
        filter: None,
        args: runview::costs::own_args(
            "gate",
            fastgate_run::session::run_redactor(&inputs.loaded.config, None),
        ),
        grant_bytes: None,
        grant_threads: None,
        picked: Vec::new(),
        leaves: (selection.tests.as_ref().ok())
            .map(|picked| runview::costs::leaves(&inputs.loaded.config, picked, None))
            .unwrap_or_default(),
        ended: Default::default(),
        saved: runview::costs::LastSave::look(Some(&inputs.repo)),
    });
    report.packages = Some(crate::commands::vulnerabilities::Project::of(
        &home,
        &inputs.loaded,
        Some(&project),
    ));
    let worktree = runview::canonical_worktree(&inputs.loaded.root)?;
    warnings.extend(crate::commands::cache::record_limit(
        &home,
        &project,
        &inputs.loaded,
    ));
    fastgate_store::logs::started::Started::now("gate").keep(&home, &project, &worktree);
    let _logs = runview::managed_logs(&inputs.loaded, &home, None)?;
    if queue.enclosing_for_run(false)?.is_some() || queue.child_memory_budget().is_some() {
        return Err(fault("a gate needs its own machine admission"));
    }
    queue.disk_paths.push(inputs.loaded.root.clone());
    let coordinator = Coordinator {
        ctx,
        args,
        mode,
        inputs,
        home: &home,
        project: &project,
        queue,
        admission: Admission {
            cap: limits::read(args),
            test_only: mode.test_only(),
        },
    };
    let interrupt = Interrupt::catch().map_err(io_fault)?;
    if interrupt.requested() {
        report.interrupt_worker();
        return Ok(Round::Ended(warnings));
    }
    let tests = selection.tests.as_ref().ok();
    let binding = limits::bind(&inputs.binding(tests)?, mode, coordinator.admission.cap);
    let empty = runview::named(&inputs.loaded, &[])?;
    let targets = tests.map_or(&[][..], |picked| &picked.targets);
    warnings.extend(crate::selection::boundaries::warnings(
        &inputs.loaded,
        targets,
        Some(inputs.tracked()),
    )?);
    warnings.extend(inputs.passed_over(mode)?);
    AfterAnswer::leave(ctx, &inputs.loaded, targets, (&home, &project));
    let again = coordinator.run(
        (tests.unwrap_or(&empty), tests.is_some()),
        (binding, ground),
        (held, &interrupt),
        report,
        &mut warnings,
    )?;
    if let Some(lease) = again {
        return Ok(Round::Again(Box::new(lease)));
    }
    report.refresh_insights(&home, &project, &inputs.loaded);
    Ok(Round::Ended(warnings))
}

struct Coordinator<'a, 'b> {
    ctx: &'a Ctx<'b>,
    args: &'a ArgMatches,
    mode: &'a Mode<'a>,
    inputs: &'a Inputs,
    home: &'a Home,
    project: &'a ProjectId,
    queue: Queue,
    admission: Admission,
}

impl Coordinator<'_, '_> {
    /// Runs the gate, or gives its grant back when a file moved while it waited for it.
    fn run(
        &self,
        // The tests, and whether their selection could be made. Without one there are none here.
        (picked, selected): (&Picked, bool),
        (binding, mut ground): (String, Ground),
        (held, interrupt): (Option<Lease>, &Interrupt),
        report: &mut Report,
        warnings: &mut Vec<Diagnostic>,
    ) -> Result<Option<Lease>, Failure> {
        let loaded = &self.inputs.loaded;
        let queue = &self.queue;
        let id = held
            .as_ref()
            .map_or_else(RunId::generate, |held| held.run().clone());
        report.kept = Kept::of(loaded, self.home, self.project, &id);
        let tests = run::Tests {
            args: self.args,
            loaded,
            picked,
            home: self.home,
            project: self.project,
            whole: !self.admission.test_only,
            commit: self.inputs.head().ok().flatten(),
            borrows: true,
        };
        let answered = tests.look(queue, &BTreeSet::new());
        report.other_rust.clear();
        for said in run::other_rust::find(loaded, &picked.targets, &answered) {
            warnings.push(said.warning);
            report.other_rust.push(said.words);
        }
        let left = tests.left(&answered);
        let mut drawn = BTreeSet::new();
        if selected && look::may_be_whole(&tests, &answered) {
            match self.look(&tests, &answered, (&id, &mut ground), interrupt, report)? {
                Ok(_) if interrupt.requested() => {
                    report.interrupt_worker();
                    return Ok(None);
                }
                Ok(rows) => {
                    for (index, row) in rows {
                        report.rungs[index] = row;
                    }
                    return Ok(None);
                }
                Err(sampled) => drawn = sampled,
            }
        }
        // The queue is asked once, for what the stored passes left.
        let (project, admission) = (self.project, self.admission);
        let mut request =
            run::gate_request(queue, loaded, project, &left, &id, admission, warnings)?;
        let history = run::gate_history(queue, loaded, project, &left, &mut request)?;
        if interrupt.requested() {
            report.interrupt_worker();
            return Ok(None);
        }
        make_room(self.ctx, (queue, &request.worktree), warnings)?;
        let timeout = fastgate_run::session::start_budget(&loaded.config, &left.targets);
        let granted = match held.filter(|held| covers(held, &request)) {
            Some(held) => Some((held, false)),
            None => self.admit(request, timeout, interrupt)?,
        };
        let Some((mut lease, waited)) = granted else {
            report.interrupt_worker();
            return Ok(None);
        };
        if waited && ground.moved(self.args, self.inputs)? {
            return Ok(Some(lease));
        }
        let databases = crate::commands::db::workers::reserve(
            loaded,
            &left.targets,
            None,
            !admission.test_only,
            0,
            &mut lease,
        )?;
        report.lease = Some(id.to_string());
        if let Some(origin) = &mut report.origin {
            origin.granted(lease.memory(), lease.threads());
        }
        let plan = crate::frame::WorkerPlan::Gate {
            binding,
            answered,
            drawn,
            databases,
            seen: self.inputs.seen.clone(),
            files: ground.began().map(str::to_owned),
        };
        let learns = history.map(|history| Learns {
            history,
            targets: left.targets,
        });
        let ran = launch_worker(
            &mut lease, &plan, timeout, interrupt, report, warnings, learns,
        );
        if ran.is_err() || report.exit() != 0 {
            let place = (self.home, self.project);
            open_ends::end_lost(place, id.as_str(), interrupt.requested());
        }
        ran.map(|()| None)
    }

    /// The grant of the queue, and whether the gate had to wait for its turn. `None` when it was
    /// stopped meanwhile.
    fn admit(
        &self,
        request: Request,
        timeout: Duration,
        interrupt: &Interrupt,
    ) -> Result<Option<(Lease, bool)>, Failure> {
        let _admitting = fastgate_base::trace::span("queue_admission");
        let (id, mut waited) = (request.run.clone(), false);
        let admitted = self.queue.admit_observed(
            request,
            Wait::Until(StartWait::deadline_after(timeout)?),
            interrupt,
            &mut |verdict| {
                waited = true;
                self.ctx
                    .admission
                    .observe_in(&self.queue, &id, TARGET, verdict);
            },
        );
        if interrupt.requested() {
            return Ok(None);
        }
        Ok(Some((admitted?, waited)))
    }
}

/// Whether the grant that a gate holds is enough for what it asks for now.
fn covers(held: &Lease, request: &Request) -> bool {
    let (ticket, ask) = (&held.record().ticket, &request.ask);
    ask.memory <= held.memory()
        && ask.threads_min <= held.threads()
        && (&ask.slots, &ask.shared_memory) == (&ticket.ask.slots, &ticket.ask.shared_memory)
        && (request.cap, request.checkout_cap) == (ticket.cap, ticket.checkout_cap)
}

/// What a gate that may borrow threads teaches the next one with the same tests.
struct Learns {
    history: WorkloadHistory,
    /// The targets that no stored pass answered before the gate asked the queue.
    targets: Vec<String>,
}

impl Learns {
    /// Records a stop at the gate's own cap, or a green gate that settled, cleaned up and ran all of these targets fresh.
    /// A history that cannot be written leaves the next gate at its usual width.
    fn record(self, lease: &Lease, stopped: bool, green: Option<MeasuredRun>, report: &Report) {
        if stopped {
            // Only a gate that may borrow learns.
            let _ = self.history.record_runner_stop(lease, true);
        } else if let Some(sample) = green
            && report.ran_fresh(&self.targets)
        {
            let sample = sample.without_loan(lease);
            let _ = self.history.record_whole(sample, lease.held_threads());
        }
    }
}

fn launch_worker(
    lease: &mut Lease,
    plan: &crate::frame::WorkerPlan,
    timeout: Duration,
    interrupt: &Interrupt,
    report: &mut Report,
    warnings: &mut Vec<Diagnostic>,
    learns: Option<Learns>,
) -> Result<(), Failure> {
    // Only the inherited stdout handle reaches the worker. It first holds what the tools told this
    // gate so far, and the worker's report goes on after it.
    let mut capture = tempfile::tempfile().map_err(io_fault)?;
    let known = crate::languages::answers();
    capture.write_all(&known).map_err(io_fault)?;
    let writer = capture.try_clone().map_err(io_fault)?;
    let mut worker = crate::frame::worker_args(lease, plan).map_err(io_fault)?;
    worker.words.splice(1..1, super::git_target::handoff_args());
    let launched = lease.run_to_end(
        &worker.words,
        StartWait::For(timeout),
        (Role::Gate, interrupt),
        |command| {
            command.stdout(writer).stderr(std::process::Stdio::null());
        },
        |_| |_: &std::path::Path| {},
    );
    if let Ok(Some(finished)) = &launched {
        run::sweep_after_worker(finished, warnings);
    }
    report.await_stages();
    let finished = launched.as_ref().ok().and_then(Option::as_ref);
    let stopped = finished.is_some_and(Finished::stopped_at_cap);
    let green = finished.and_then(|finished| MeasuredRun::judged(finished, 0));
    let capture = (capture, known.len() as u64);
    // The worker's verdicts settle from its report before its servers retire, so neither a slow
    // cleanup nor an interrupt during it changes them, and a failed cleanup adds to them.
    let settled = settle::settle(report, capture, launched, interrupt, lease.runner_memory());
    let cleanup = crate::commands::db::retire_workers(lease);
    if let Some(learns) = learns {
        let green = green.filter(|_| settled.is_ok() && cleanup.is_ok());
        learns.record(lease, stopped, green, report);
    }
    match (settled, cleanup) {
        (Ok(()), cleanup) => cleanup,
        (Err(failure), Ok(())) => Err(failure),
        (Err(mut failure), Err(cleanup)) => {
            failure.0.extend(cleanup.0);
            Err(failure)
        }
    }
}

pub(super) fn io_fault(why: impl std::fmt::Display) -> Failure {
    fault(format!("the gate worker report could not settle ({why})"))
}
