//! Hold the checkout while the gate worker runs and retires.

use super::{
    Admission, TARGET,
    ground::Ground,
    limits,
    plan::{Inputs, Mode, Selection},
    report::{Kept, Report},
    shown::Shown,
};
use crate::commands::cache::daily::make_room;
use crate::commands::resources::funding;
use crate::commands::{inspect, open_ends, queue, run};
use crate::frame::events::worker::Relay;
use crate::frame::spec::{Ctx, Failure};
use crate::runview::{self, Picked};
use clap::ArgMatches;
use fastgate_base::{RunId, sync::lock};
use fastgate_diag::Diagnostic;
use fastgate_exec::process::guard::Guard;
use fastgate_queue::{Lease, Queue, launch::Interrupt};
use fastgate_run::verdict_cache::Waited;
use fastgate_schedule::{Cap, Class};
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::git::Repo;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::sync::Mutex;

mod admission;
mod begin;
mod look;
mod settle;
mod work;
mod worker;
pub(super) use crate::commands::run::fault;
use admission::{Before, Learns};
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
    let loaded = load(args, report)?;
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
    let earlier = Earlier::default();
    let mut round = selected(ctx, (args, mode), (loaded, repo), earlier, report)?;
    loop {
        let earlier = match round {
            Round::Ended(warnings) => return Ok(warnings),
            Round::Again(earlier) => *earlier,
        };
        report.begin_again(&earlier.why);
        let loaded = load(args, report)?;
        let repo = Repo::open_kept(&loaded.root)?;
        round = selected(ctx, (args, mode), (loaded, repo), earlier, report)?;
    }
}

/// Reads the config. A gate without one ends as any other command does then.
fn load(args: &ArgMatches, report: &mut Report) -> Result<Loaded, Failure> {
    let loaded = run::session_environment::load(args);
    loaded.inspect_err(|why| report.unread_config = Some(why.exit_code()))
}

/// How a gate ended that selected its work once.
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
    (args, mode): (&ArgMatches, &Mode<'_>),
    (loaded, repo): (Loaded, Repo),
    earlier: Earlier,
    report: &mut Report,
) -> Result<Round, Failure> {
    let ground = Ground::take(&loaded, &repo)?;
    super::exact::check(args, &repo, &loaded)?;
    let local = super::exact::local_changes(args, &loaded);
    let sight = crate::frame::WorkerPlan::sight(None);
    let selection = Selection::make(loaded, repo, mode, sight)?;
    let blind = ground.blind();
    let round = supervise(ctx, (args, mode), (&selection, ground), earlier, report)?;
    let Round::Ended(mut warnings) = round else {
        return Ok(round);
    };
    warnings.extend(blind.into_iter().chain(local));
    // Under the lock and before the last look at the commit, so it is the tree the rungs saw.
    let Inputs { loaded, repo, .. } = &selection.inputs;
    let check =
        !mode.test_only() && !report.was_interrupted() && !loaded.config.project_rules.is_empty();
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
        // The gate needs a memory cap whatever the guard says, so the guard is not read here.
        let declared = fastgate_exec::isolation::host::declared(queue.scopes);
        let asked = fastgate_exec::capabilities::Asked::MemorySoft;
        if fastgate_exec::capabilities::plan(&declared, &asked, Guard::Required).is_err() {
            return Err(fault(gate_plan_refusal(&declared)));
        }
        Ok(Self {
            home,
            project,
            queue,
            warnings,
        })
    }
}

fn gate_plan_refusal(declared: &fastgate_exec::capabilities::Declared) -> &'static str {
    use fastgate_exec::capabilities::Kind;
    match declared.backend {
        Kind::Systemd | Kind::Group => "the ladder needs a user systemd scope",
        other => other.gate_refusal(),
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
    funding::inherit(&inputs.loaded, &lease);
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
        return Err(fault("the gate plan changed while waiting for its lease"));
    }
    Ok(())
}

fn supervise(
    ctx: &Ctx<'_>,
    (args, mode): (&ArgMatches, &Mode<'_>),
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
    // What the rounds before this one held belongs to the gate too.
    let widths = report.origin.take().and_then(|before| before.widths);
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
        threads_maximum: None,
        widths,
        picked: Vec::new(),
        wide: selection.tests.as_ref().ok().and_then(|p| p.wide.clone()),
        leaves: (selection.tests.as_ref().ok())
            .map(|picked| runview::costs::leaves(&inputs.loaded.config, picked, None))
            .unwrap_or_default(),
        ended: Default::default(),
        saved: runview::costs::LastSave::look(Some(&inputs.repo)),
    });
    let worktree = runview::canonical_worktree(&inputs.loaded.root)?;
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
    mode: &'a Mode<'a>,
    inputs: &'a Inputs,
    home: &'a Home,
    project: &'a ProjectId,
    queue: Queue,
    admission: Admission,
}

/// Gives back a grant that no worker of the gate used, and tells the report that it had it.
fn give_back(held: Option<Lease>, report: &mut Report) {
    if let (Some(held), Some(origin)) = (held, &mut report.origin) {
        origin.held(held.widths());
    }
}

impl Coordinator<'_, '_> {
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
        report.reserve = Some(crate::runview::output::reserve(&loaded.reserve.effective));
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
            tells: None,
            waited: &in_vain,
        };
        let mut answered = tests.look(queue, &BTreeSet::new());
        answered.confirming = stopped.is_some();
        if let Some(check) = &report.confirmation {
            check.require_fresh(&mut answered);
        }
        report.other_rust.clear();
        for said in run::other_rust::find(loaded, &picked.targets, &answered) {
            warnings.push(said.warning);
            report.other_rust.push(said.words);
        }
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
                    give_back(held, report);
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
        let (request, history) = run::gate_request(
            (queue, self.home),
            loaded,
            project,
            &left,
            &id,
            admission,
            warnings,
        )?;
        if interrupt.requested() {
            report.interrupt_worker();
            return Ok(None);
        }
        make_room(self.ctx, (queue, &request.worktree), warnings)?;
        let shown = report.shown.get_or_insert_with(|| Shown::start(self.ctx));
        shown.plan((loaded, self.home, project), picked, &answered);
        let timeout = fastgate_run::session::start_budget(&loaded.config, &left.targets);
        let asked = (request.clone(), timeout);
        let granted = match held {
            Some(held) if held.covers(&request) => Some((held, false)),
            held => {
                give_back(held, report);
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
                why: format!("{changed} while the gate waited, so it chose its work again"),
                service_retries,
            }));
        }
        funding::reserve(loaded, &left.targets, None, &mut lease)?;
        report.lease = Some(id.to_string());
        if let Some(shown) = &report.shown {
            shown.granted(queue, &lease, interrupt);
        }
        if let Some(origin) = &mut report.origin {
            // It only stands in a line at the end, so a gate goes on without it.
            let maximum = queue.maximum_threads(&lease).ok();
            origin.granted(lease.memory(), lease.threads(), maximum);
        }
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
            (report, warnings),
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
                why: "a check with a service had to run after a file changed, so the gate \
                      reserved its service"
                    .into(),
                stopped: None,
                service_retries: service_retries + 1,
            },
        }))
    }
}

pub(super) fn io_fault(why: impl std::fmt::Display) -> Failure {
    fault(format!("the gate worker report could not settle ({why})"))
}

#[cfg(test)]
mod tests {
    use super::gate_plan_refusal;
    use fastgate_exec::capabilities::{Declared, Enforcement, Kind, Probed, Readings};

    #[test]
    fn gate_plan_refusal_names_systemd_only_on_linux() {
        let group = Declared::linux(Readings {
            manager: Ok(false),
            io: Ok(true),
            cpu: Ok(true),
            swap: Ok(true),
            write_sampling: true,
        });
        assert_eq!(
            gate_plan_refusal(&group),
            "the ladder needs a user systemd scope"
        );
        let darwin = Declared::darwin(Err("denied".into()));
        assert_eq!(gate_plan_refusal(&darwin), Kind::Darwin.gate_refusal());
        assert!(!gate_plan_refusal(&darwin).contains("systemd"));
        let kernel = Probed::Known(Enforcement::Kernel);
        let job = Declared::job(kernel.clone(), kernel);
        assert_eq!(gate_plan_refusal(&job), Kind::Job.gate_refusal());
    }
}
