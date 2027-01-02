//! Hold the checkout while the worker of a run of several kinds runs and retires.

use super::{
    Admission, TARGET,
    ground::Ground,
    limits,
    plan::{Inputs, Selection},
    report::Report,
};
use crate::commands::cache::daily::make_room;
use crate::commands::resources::funding;
use crate::commands::{inspect, open_ends, queue, run};
use crate::frame::events::{Plan, RunLimits, seen::Seen, worker::Relay};
use crate::frame::spec::{Ctx, Failure};
use crate::runview::{self, Picked};
use crate::selection::{
    asked::Asked,
    step::{Step, listed},
};
use clap::ArgMatches;
use fastgate_base::{RunId, sync::lock};
use fastgate_diag::Diagnostic;
use fastgate_exec::process::guard::{self, Guard};
use fastgate_queue::{Lease, Queue, launch::Interrupt};
use fastgate_run::verdict_cache::Waited;
use fastgate_schedule::{Cap, Class};
use fastgate_store::checkout_lock;
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::git::Repo;
use std::any::Any;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::sync::Mutex;

mod admission;
mod begin;
mod look;
mod settle;
mod within;
mod work;
mod worker;
pub(super) use crate::commands::run::fault;
use admission::{Before, Learns};
use work::Work;

pub(super) fn run(
    ctx: &Ctx<'_>,
    args: &ArgMatches,
    (asked, loaded): (&Asked, &Loaded),
    report: &mut Report,
) -> Result<Vec<Diagnostic>, Failure> {
    let mut loaded = loaded.clone();
    let repo = Repo::open_kept(&loaded.root)?;
    let sight = crate::frame::WorkerPlan::sight(ctx.run_worker.as_ref());
    if let Some(worker) = &ctx.run_worker {
        // The supervisor holds the checkout lock for its worker, so these looks are under it.
        let ground = Ground::take_again(&loaded, &repo, worker.files())?;
        super::exact::check(args, &repo, &loaded)?;
        let selection = Selection::make(loaded, repo, asked, sight)?;
        return work(ctx, (args, asked), worker, (selection, ground), report);
    }
    report.root = Some(loaded.root.clone());
    // Lock before any Git selection: a second run that needs this checkout alone is refused before
    // it selects, and the worker runs the selection made under this lock.
    let (_checkout, waited) = hold(&repo, asked, args)?;
    if waited {
        loaded = load(args, report)?;
    }
    let earlier = Earlier::default();
    let mut round = selected(ctx, (args, asked), (loaded, repo), earlier, report)?;
    loop {
        let earlier = match round {
            Round::Ended(warnings) => return Ok(warnings),
            Round::Again(earlier) => *earlier,
        };
        if let Some(live) = ctx.live {
            live.again(&earlier.why);
        }
        report.begin_again();
        let loaded = load(args, report)?;
        let repo = Repo::open_kept(&loaded.root)?;
        round = selected(ctx, (args, asked), (loaded, repo), earlier, report)?;
    }
}

/// The checkout for a run of several kinds alone, so that all of them check the same files, and
/// beside other runs for a run of one. Also whether it had to wait for that, in which the files can
/// have changed.
fn hold(repo: &Repo, asked: &Asked, args: &ArgMatches) -> Result<(Box<dyn Any>, bool), Failure> {
    if asked.steps.len() > 1 {
        let alone = checkout_lock::exclusive(&repo.git_dir).map_err(checkout_in_use)?;
        return Ok((Box::new(alone), false));
    }
    let mut waited = false;
    let again = || asked.typed(&run::rerun_of(args));
    let shared = run::share_checkout(&repo.git_dir, || waited = true, again)?;
    Ok((Box::new(shared), waited))
}

/// Why the run may not have the checkout for itself.
fn checkout_in_use(why: std::io::Error) -> Failure {
    let busy = why.kind() == std::io::ErrorKind::WouldBlock;
    if !busy {
        return fault(format!("the run could not lock the checkout ({why})"));
    }
    Diagnostic::error(
        &fastgate_diag::codes::queue::COMMAND_NOT_RUN,
        "another run uses this checkout, and a run of several kinds of checks needs it alone, so \
         that all of them check the same files",
    )
    .note("run it once the other one ended, or run one kind, such as `fastgate run --only tests`")
    .next("fastgate queue")
    .into()
}

/// Reads the config again. A run without one ends as any other command does then.
fn load(args: &ArgMatches, report: &mut Report) -> Result<Loaded, Failure> {
    let loaded = run::session_environment::load(args);
    loaded.inspect_err(|why| report.unread_config = Some(why.exit_code()))
}

/// How a run ended that selected its work once.
enum Round {
    Ended(Vec<Diagnostic>),
    /// It has no verdict and begins again.
    Again(Box<Earlier>),
}

/// What the rounds of a gate before this one left.
#[derive(Default)]
struct Earlier {
    /// The grant that a round waited for in the queue while a file moved, or while a stored pass that
    /// answered a test ended. No part of it stands on anything yet.
    held: Option<Lease>,
    /// The round that was stopped at its own memory limit.
    stopped: Option<Before>,
    /// What the gate waited for in vain.
    waited: Waited,
    /// Why the gate begins again, for the one who watches it.
    why: String,
    /// How many times the gate restarted to reserve services for late-starting checks.
    service_retries: u8,
}

/// Selects the gate's work from the files as they are now, and supervises it.
fn selected(
    ctx: &Ctx<'_>,
    (args, asked): (&ArgMatches, &Asked),
    (loaded, repo): (Loaded, Repo),
    earlier: Earlier,
    report: &mut Report,
) -> Result<Round, Failure> {
    let ground = Ground::take(&loaded, &repo)?;
    super::exact::check(args, &repo, &loaded)?;
    let local = super::exact::local_changes(args, &loaded);
    let sight = crate::frame::WorkerPlan::sight(None);
    let selection = Selection::make(loaded, repo, asked, sight)?;
    let blind = ground.blind();
    let round = supervise(ctx, (args, asked), (&selection, ground), earlier, report)?;
    let Round::Ended(mut warnings) = round else {
        return Ok(round);
    };
    report.narrow(&selection.inputs.loaded, selection.tests.as_ref().ok());
    warnings.extend(blind.into_iter().chain(local));
    // Under the lock and before the last look at the commit, so it is the tree the rungs saw.
    let Inputs { loaded, repo, .. } = &selection.inputs;
    let check = asked.whole(Step::Check)
        && !report.was_interrupted()
        && !loaded.config.project_rules.is_empty();
    let inspection = check.then(|| Box::new(inspect::judge(args, loaded, repo)));
    report.exact = super::exact::confirm(args, repo)?;
    report.inspection = inspection;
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
        let declared = fastgate_exec::isolation::host::declared(queue.scopes);
        let asked = fastgate_exec::capabilities::Asked::memory();
        if fastgate_exec::capabilities::plan(&declared, &asked, Guard::from_env()?).is_err() {
            let why = "the machine queue has no user systemd scope";
            return Err(guard::unavailable(why).into());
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
    (args, asked): (&ArgMatches, &Asked),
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
        .ok_or_else(|| fault("the worker of the run has no verified lease"))?;
    funding::inherit(&inputs.loaded, &lease);
    report.granted(&lease);
    let cap = limits::read(args);
    let binding = inputs.binding(tests.as_ref().ok())?;
    let answered = worker.answered();
    verify_worker(
        &inputs,
        &machine,
        &lease,
        worker,
        limits::bind(&binding, asked, cap),
        cap,
    )?;
    let relay = (ctx.event_address).and_then(|to| Relay::open(to, lease.run().as_str()));
    let waited = RefCell::new(answered.waited.clone());
    let times = Mutex::new(Vec::new());
    let ctx = Ctx {
        gate_times: Some(&times),
        ..ctx.clone()
    };
    let work = Work {
        ctx: &ctx,
        relay: relay.as_ref(),
        args,
        asked,
        inputs: &inputs,
        home: &machine.home,
        project: &machine.project,
        queue: &machine.queue,
        run: lease.run(),
        command: lease.run(),
        lease: Some(&lease),
        answered: &answered,
        // The binding holds the selection, and only the look at the files says whether one that
        // the supervisor read a pass for is another since.
        answers_hold: worker.files() == ground.began(),
        drawn: &worker.drawn(),
        waited: &waited,
    };
    let mut ground = ground;
    if worker.files() == ground.began() {
        ground.remember(&inputs.loaded, &inputs.repo, &answered);
    }
    let commands = match worker {
        crate::frame::WorkerPlan::Gate { commands, .. } => commands.as_deref(),
        _ => None,
    };
    let ran = work.run(&lease, tests, ground, commands, report);
    report.pending_timings = std::mem::take(&mut *lock(&times));
    ran.map(|()| machine.warnings)
}

fn verify_worker(
    inputs: &Inputs,
    machine: &Machine,
    lease: &Lease,
    worker: &crate::frame::WorkerPlan,
    binding: String,
    ceiling: Cap,
) -> Result<(), Failure> {
    lease.verify_limits(
        (machine.project.as_str(), &inputs.repo.top),
        (Cap::default(), ceiling),
    )?;
    let who = &lease.record().ticket.who;
    if who.target != TARGET
        || who.class != Class::Suite
        || !matches!(worker, crate::frame::WorkerPlan::Gate { binding: expected, .. } if *expected == binding)
    {
        return Err(fault(
            "the plan of the run changed while it waited for its lease",
        ));
    }
    Ok(())
}

fn supervise(
    ctx: &Ctx<'_>,
    (args, asked): (&ArgMatches, &Asked),
    (selection, ground): (&Selection, Ground),
    earlier: Earlier,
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
    if let (None, Some(live)) = (&report.place, ctx.live) {
        live.daily(crate::commands::update::daily::start(
            live.draws(),
            home.root(),
        ));
    }
    report.place = Some((home.clone(), project.clone()));
    let tests = selection.tests.as_ref().ok();
    if let Some(live) = ctx.live {
        live.origin(runview::costs::Origin {
            home: home.clone(),
            project: project.clone(),
            root: inputs.loaded.root.clone(),
            commit: inputs.head().ok().flatten().map(str::to_owned),
            filter: None,
            args: runview::costs::own_args(
                "run",
                fastgate_run::session::run_redactor(&inputs.loaded.config, None),
            ),
            grant_bytes: None,
            grant_threads: None,
            threads_maximum: None,
            widths: None,
            picked: Vec::new(),
            wide: tests.and_then(|picked| picked.wide.clone()),
            leaves: tests
                .map(|picked| runview::costs::leaves(&inputs.loaded.config, picked, None))
                .unwrap_or_default(),
            ended: Default::default(),
            saved: runview::costs::LastSave::look(Some(&inputs.repo)),
        });
    }
    let worktree = runview::canonical_worktree(&inputs.loaded.root)?;
    fastgate_store::logs::started::Started::now("run").keep(&home, &project, &worktree);
    let _logs = runview::managed_logs(&inputs.loaded, &home, run::log_flag(args))?;
    let share = queue.enclosing_for_run(false)?;
    if share.is_some() || queue.child_memory_budget().is_some() {
        within::allowed(asked)?;
    }
    if let Some(lease) = &share {
        let machine = (&home, &project, &queue);
        within::run(ctx, (args, asked), (inputs, ground), machine, lease, report)?;
        return Ok(Round::Ended(warnings));
    }
    queue.disk_paths.push(inputs.loaded.root.clone());
    let coordinator = Coordinator {
        ctx,
        args,
        asked,
        inputs,
        home: &home,
        project: &project,
        queue,
        admission: Admission {
            cap: limits::read(args),
            test_only: asked.tests_alone(),
            raise: earlier.stopped.as_ref().map(|stopped| stopped.raise),
        },
    };
    let interrupt = Interrupt::catch().map_err(io_fault)?;
    if interrupt.requested() {
        report.interrupt_worker();
        return Ok(Round::Ended(warnings));
    }
    let (selected, held) = ((selection, ground), (earlier, &interrupt));
    let again = match coordinator.begin(selected, held, report, &mut warnings) {
        // The stop ends a question under way, so its error is no fault of the gate.
        Err(why) if interrupt.requested() => {
            report.interrupt_worker();
            report.add(why.0);
            None
        }
        again => again?,
    };
    if let Some(earlier) = again {
        return Ok(Round::Again(Box::new(earlier)));
    }
    // Under the checkout lock and before the last look at the commit.
    report.judge_change(&home, &project, &inputs.loaded);
    if interrupt.requested() && report.exit() != 130 {
        report.interrupted();
    }
    Ok(Round::Ended(warnings))
}

struct Coordinator<'a, 'b> {
    ctx: &'a Ctx<'b>,
    args: &'a ArgMatches,
    asked: &'a Asked,
    inputs: &'a Inputs,
    home: &'a Home,
    project: &'a ProjectId,
    queue: Queue,
    admission: Admission,
}

/// Gives back a grant that no worker of the run used, and tells the frame that it had it.
fn give_back(held: Option<Lease>, ctx: &Ctx<'_>) {
    if let (Some(held), Some(live)) = (held, ctx.live) {
        live.held(held.widths());
    }
}

impl Coordinator<'_, '_> {
    /// Shows the run that is to come under its name `id`, and opens its log the first time.
    fn show(&self, picked: &Picked, id: &RunId) {
        let Some(live) = self.ctx.live else { return };
        let (loaded, home, project) = (&self.inputs.loaded, self.home, self.project);
        live.run_id(id.as_str());
        let words: Vec<_> = self.asked.steps.iter().map(|step| step.word()).collect();
        let named = run::log_flag(self.args);
        live.plan(Plan {
            limits: RunLimits::of(loaded),
            kinds: Some(listed(&words)),
            targets: runview::expected((home, project), (&loaded.config, &picked.targets), None),
            header: picked.header.clone(),
            log: runview::log_place(loaded, home, project, id.as_str(), named, live.headless()),
            theme: crate::commands::tui::settings::theme_of(live, home),
        });
    }

    /// The run holds its grant: the queue's readers see from now on what it does. What still runs
    /// when `interrupt` comes is what the report names.
    fn granted(&self, lease: &Lease, interrupt: &Interrupt) {
        let Some(live) = self.ctx.live else { return };
        // It only stands in a line at the end, so a run goes on without it.
        let maximum = self.queue.maximum_threads(lease).ok();
        live.granted(lease.memory(), lease.threads(), maximum);
        live.stopped_by(interrupt.flag());
        // Only a view reads it.
        if let Ok(board) = self.queue.store.board(lease.run()) {
            live.share(board);
        }
    }

    /// Runs the gate, or gives back what the next round begins with: the grant when what it chose is
    /// out of date after the wait for it, or the stop at its own memory limit.
    fn run(
        &self,
        // The tests, and whether their selection could be made. Without one there are none here.
        (picked, selected): (&Picked, bool),
        (binding, mut ground): (String, Ground),
        (earlier, interrupt): (Earlier, &Interrupt),
        report: &mut Report,
        warnings: &mut Vec<Diagnostic>,
    ) -> Result<Option<Earlier>, Failure> {
        let Earlier {
            held,
            stopped,
            service_retries,
            ..
        } = earlier;
        let in_vain = RefCell::new(earlier.waited);
        let loaded = &self.inputs.loaded;
        let queue = &self.queue;
        let id = held
            .as_ref()
            .map_or_else(RunId::generate, |held| held.run().clone());
        report.reserve = Some(runview::output::reserve(&loaded.reserve.effective));
        report.id = Some(id.to_string());
        self.show(picked, &id);
        let tests = run::Tests {
            args: self.args,
            loaded,
            picked,
            home: self.home,
            project: self.project,
            whole: self.asked.takes_day_old(),
            commit: self.inputs.head().ok().flatten(),
            borrows: true,
            tells: None,
            waited: &in_vain,
        };
        let mut answered = tests.look(queue, &BTreeSet::new());
        answered.confirming = stopped.is_some();
        if let Some(check) = &report.confirmation {
            check.require_fresh(&mut answered);
        }
        let other_rust = run::other_rust::find(loaded, &picked.targets, &answered);
        warnings.extend(other_rust);
        let left = tests.left(&answered);
        let mut drawn = BTreeSet::new();
        let mut commands = None;
        if selected && report.confirmation.is_none() && look::may_be_whole(&tests, &answered) {
            match self.look(
                &tests,
                &answered,
                (&id, &mut ground, &mut commands),
                interrupt,
                report,
            )? {
                Ok(_) if interrupt.requested() => {
                    report.interrupt_worker();
                    return Ok(None);
                }
                Ok(rows) => {
                    give_back(held, self.ctx);
                    for row in rows {
                        report.rungs.tell(row);
                    }
                    return Ok(None);
                }
                Err(sampled) => drawn = sampled,
            }
        }
        if let Some(lease) = &held {
            funding::inherit(loaded, lease);
        }
        // The queue is asked for what the stored passes left.
        let (project, admission) = (self.project, self.admission);
        let (mut request, history) = run::gate_request(
            (queue, self.home),
            loaded,
            project,
            &left,
            &id,
            admission,
            warnings,
        )?;
        // Inside another run it leaves room for what that run starts beside it.
        if let Some(share) = queue.child_thread_share() {
            request.ask.at_most(share);
        }
        if interrupt.requested() {
            report.interrupt_worker();
            return Ok(None);
        }
        make_room(self.ctx, (queue, &request.worktree), warnings)?;
        if let Some(live) = self.ctx.live {
            for name in answered.passes.keys() {
                live.observe(None, Seen::reused(name));
            }
        }
        let timeout = fastgate_run::session::start_budget(&loaded.config, &left.targets);
        let asked = (request.clone(), timeout);
        let granted = match held {
            Some(held) if held.covers(&request) => Some((held, false)),
            held => {
                give_back(held, self.ctx);
                self.admit(request, timeout, interrupt)?
            }
        };
        let Some((mut lease, waited)) = granted else {
            report.interrupt_worker();
            return Ok(None);
        };
        warnings.append(&mut lease.not_ended);
        let changed = if !waited {
            None
        } else if ground.moved(self.args, self.inputs)? {
            Some("a file changed")
        } else {
            (!tests.still_answered(&answered)).then_some("a stored pass ended")
        };
        if let Some(changed) = changed {
            return Ok(Some(Earlier {
                held: Some(lease),
                stopped,
                waited: in_vain.take(),
                why: format!("{changed} while the run waited, so it chose its work again"),
                service_retries,
            }));
        }
        funding::reserve(loaded, &left.targets, None, &mut lease)?;
        report.granted(&lease);
        self.granted(&lease, interrupt);
        // The looks at the other rungs waited too.
        answered.waited = in_vain.borrow().clone();
        let plan = crate::frame::WorkerPlan::Gate {
            binding,
            commands,
            answered,
            drawn,
            seen: self.inputs.seen.clone(),
            files: ground.began().map(str::to_owned),
        };
        let learns = Learns {
            queue,
            asked,
            history,
            width: run::gate_width(loaded, &left, admission.test_only),
            targets: left.targets,
            before: stopped,
            service_retries,
        };
        let ran = self.launch_worker(
            (&mut lease, &plan),
            (timeout, interrupt),
            (report, warnings, &picked.targets),
            learns,
        );
        if !matches!(ran, Ok(None)) || report.exit() != 0 {
            let place = (self.home, self.project);
            open_ends::end_lost(place, id.as_str(), interrupt.requested());
        }
        in_vain.borrow_mut().reopen();
        Ok(ran?.map(|retry| match retry {
            worker::Retry::Confirm => Earlier {
                waited: in_vain.take(),
                why: "a test passed only on retry, so the group runs without extra tests".into(),
                service_retries,
                ..Earlier::default()
            },
            worker::Retry::Memory(stopped) => Earlier {
                held: None,
                waited: in_vain.take(),
                why: stopped.said().cause,
                stopped: Some(*stopped),
                service_retries,
            },
            worker::Retry::ServiceReservation => Earlier {
                held: None,
                waited: in_vain.take(),
                why: "a check with a service had to run after a file changed, so the run \
                      reserved its service"
                    .into(),
                stopped: None,
                service_retries: service_retries + 1,
            },
        }))
    }
}

pub(super) fn io_fault(why: impl std::fmt::Display) -> Failure {
    fault(format!(
        "the report of the run's worker could not settle ({why})"
    ))
}
