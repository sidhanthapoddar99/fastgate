//! Admit and supervise the targets left after the starter's stored-pass lookup.

use super::{
    Ctx, Diagnostic, Failure, File, Graph, Home, Lease, Outcome, Queue, Request, Role, RunId,
    Settled, StartWait, Supervised, Work, WorkerPlan, builds, code, fault, finish, forecast,
    interrupted_outcome, keep_timings, launch_graph, launch_role, look, output_fault, queue_fault,
    request, serial_width, supervised, with_handoff_waits,
};
use crate::commands::cache::daily::make_room;
use crate::commands::resources::funding;
use crate::commands::run::{Confirmation, Stands, disks};
use fastgate_lang_rust::builds::lane::Held;
use fastgate_queue::{Finished, history::WorkloadHistory, launch::Interrupt};
use fastgate_schedule::Wait;
use std::ops::ControlFlow::{self, Break, Continue};
use std::time::Instant;

/// What may start the work of this round once more.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Again {
    /// A recovery that has to be confirmed, or a stop at the run's own memory limit.
    Any,
    /// Only a stop at the smaller share that the run took beside others.
    SmallShare,
    Nothing,
}

impl Again {
    fn of(turn: &Turn, audit: bool) -> Self {
        match turn {
            Turn::First | Turn::Reselected(_) if !audit => Self::Any,
            Turn::Repeat(_) => Self::Nothing,
            _ => Self::SmallShare,
        }
    }

    /// Whether a stop at the memory limit may start the work once more. `small` says that the limit
    /// was the smaller share beside others, and `inside` that the run has its limit from another
    /// run, where no stop teaches it to ask for more.
    fn after_memory_stop(self, small: bool, inside: bool) -> bool {
        match self {
            Self::Any => small || !inside,
            Self::SmallShare => small,
            Self::Nothing => false,
        }
    }
}

struct Starter<'a> {
    again: Again,
    ctx: &'a Ctx<'a>,
    home: &'a Home,
    queue: &'a Queue,
    work: &'a Work<'a>,
}

pub(super) type BuildLane = Option<Result<Held, String>>;

/// Keep all three guards through reporting. Release the lease before the lane and interrupt handler.
pub(in crate::commands::run) struct Grant {
    waited: bool,
    lease: Lease,
    lane: BuildLane,
    interrupt: Interrupt,
    asked: Request,
}

/// A first look can be stale after admission. A last round is already
/// checking work that started, so it must keep its original selection.
pub(in crate::commands::run) enum Turn {
    First,
    Reselected(Box<Grant>),
    Repeat(forecast::Raise),
    Confirm(Confirmation),
    Last,
}

pub(in crate::commands::run) type Attempt = ControlFlow<Box<Grant>, Outcome>;

pub(super) fn run(
    ctx: &Ctx<'_>,
    home: &Home,
    queue: &Queue,
    work: &Work<'_>,
    mut warnings: Vec<Diagnostic>,
    turn: Turn,
) -> Result<Attempt, Failure> {
    let graph = launch_graph(work, &mut warnings);
    let queue = scoped_queue(ctx, queue, work, graph.is_some(), &mut warnings)?;
    let starter = Starter {
        again: Again::of(&turn, work.audit),
        ctx,
        home,
        work,
        queue: &queue,
    };
    if let Turn::Reselected(grant) = &turn {
        funding::inherit(work.loaded, &grant.lease);
    }
    let raise = match &turn {
        Turn::Repeat(raise) => Some(*raise),
        _ => None,
    };
    let (mut request, role, history) = starter.size(graph, raise, &mut warnings)?;
    // What a split grant could have been counts the services too.
    if let Some(raise) = raise.filter(|raise| raise.split) {
        raise.apply(&queue, &mut request)?;
    }
    if let Turn::Confirm(check) = &turn {
        warnings.extend(check.warnings.iter().cloned());
    }
    let last = matches!(turn, Turn::Last | Turn::Repeat(_) | Turn::Confirm(..));
    let grant = match starter.take(request, turn, &mut warnings)? {
        Break(outcome) => return Ok(Continue(outcome)),
        Continue(grant) => grant,
    };
    if grant.waited && !last && !work.audit && changed(work) {
        return Ok(Break(Box::new(grant)));
    }
    starter
        .supervise(grant, role, history, warnings)
        .map(Continue)
}

/// Changes to files can only change a selection made against a reference.
/// Check the checkout after a wait, never on the ordinary start path.
fn changed(work: &Work<'_>) -> bool {
    if !work.loaded.unchanged() {
        return true;
    }
    if !work.args.is_some_and(|args| args.contains_id("changed")) {
        return false;
    }
    let Ok(repo) = work.checkout.repo() else {
        return true;
    };
    if repo.head().ok().flatten().as_deref() != work.commit {
        return true;
    }
    let moved = fastgate_run::verdict_cache::checkout_moved(work.loaded, work.started);
    repo.offer_listing();
    moved || fastgate_lang_rust::cargo::workspace_moved(work.started)
}

fn scoped_queue(
    ctx: &Ctx<'_>,
    queue: &Queue,
    work: &Work<'_>,
    parallel: bool,
    warnings: &mut Vec<Diagnostic>,
) -> Result<Queue, Failure> {
    let mut scoped = queue.clone();
    if parallel {
        scoped.disk_paths.push(work.loaded.root.clone());
    }
    let mut selected = scoped.clone();
    let outputs = disks::selection(work.loaded, &work.picked.targets)?;
    selected.disk_paths.extend(outputs);
    let checkout = work.checkout.folder(work.loaded)?;
    let policy = make_room(ctx, (&selected, &checkout), warnings)?;
    if !parallel {
        if let Some(live) = ctx.live {
            live.serial();
        }
        return Ok(selected);
    }
    if let Some(policy) = policy {
        selected.check_disks(&policy).map_err(queue_fault)?;
    }
    Ok(scoped)
}

impl Starter<'_> {
    fn size(
        &self,
        graph: Option<Graph<RunId>>,
        raise: Option<forecast::Raise>,
        warnings: &mut Vec<Diagnostic>,
    ) -> Result<(Request, Role, Option<WorkloadHistory>), Failure> {
        let (work, queue) = (self.work, self.queue);
        let _sizing = fastgate_base::trace::span("queue_sizing");
        let mut request = request(queue, work)?;
        if let Some(graph) = &graph {
            work.size_threads(&mut request.ask, Some(graph));
            let (threads, memory) = queue.stable_capacity(&request)?;
            (request.ask).fund_leaves(graph.nodes().count(), threads, memory);
        } else {
            serial_width(self.home, work, &mut request.ask);
        }
        let role = launch_role(work, graph);
        let told = warnings.len();
        let (history, why) = forecast::load(queue, self.home, work, &mut request, warnings)?;
        if let Some(raise) = raise.filter(|raise| !raise.split) {
            // The line about the repeat already says what it gets.
            warnings.truncate(told);
            raise.apply(queue, &mut request)?;
        }
        if let Some(why) = why {
            self.ctx.admission.asks_memory_because(&request.run, why);
        }
        funding::require_room(
            work.loaded,
            &work.picked.targets,
            work.filter,
            &mut request,
            queue,
            history.as_ref(),
        )?;
        let fitted = queue
            .fit_default_memory(&mut request)
            .map_err(queue_fault)?;
        warnings.extend(fitted);
        Ok((request, role, history))
    }

    fn take(
        &self,
        request: Request,
        turn: Turn,
        warnings: &mut Vec<Diagnostic>,
    ) -> Result<ControlFlow<Outcome, Grant>, Failure> {
        if let Turn::Reselected(mut held) = turn {
            let work = self.work;
            let shared = builds::shares(&work.loaded.config, &work.picked.targets, work.checkout);
            if held.lease.covers(&request) && held.lane.is_some() == shared {
                held.waited = false;
                held.asked = request;
                return Ok(Continue(*held));
            }
            drop(held);
        }
        self.admit(request, warnings)
    }

    fn admit(
        &self,
        mut request: Request,
        warnings: &mut Vec<Diagnostic>,
    ) -> Result<ControlFlow<Outcome, Grant>, Failure> {
        let (ctx, queue, work) = (self.ctx, self.queue, self.work);
        let asked = request.clone();
        let target = self.target();
        let mut waited = false;
        let (interrupt, limit, lane) = self.take_lane(&request, target, &mut waited)?;
        // The wait for a lane is a stage of its own, because the run is not in the queue yet.
        let _admit = fastgate_base::trace::span("queue_admission");
        request.builds = builds::first_build(self.home, work, &lane);
        // The wait for a lane ended, so the run must not join the queue either.
        if interrupt.requested() {
            return Ok(cancelled(ctx, warnings));
        }
        // The queue could only say that the time is over, not what took it.
        if let Some(Err(why)) = &lane
            && Instant::now() >= limit
        {
            return Err(fault(format!("the run could not start in time: {why}")));
        }
        let mut observe = |verdict: &fastgate_schedule::schedule::Verdict| {
            waited = true;
            ctx.admission.observe_in(queue, &asked.run, target, verdict)
        };
        if !work.loaded.project.resource.is_empty() {
            let check = || {
                if interrupt.requested() || Instant::now() >= limit {
                    return Err(Diagnostic::error(
                        &code::COMMAND_NOT_RUN,
                        "resource collection interrupted before admission",
                    )
                    .boxed());
                }
                Ok(())
            };
            let sweep = crate::commands::resources::recovery::before_admission(
                &queue.store,
                self.home,
                warnings,
                &check,
            );
            if interrupt.requested() {
                return Ok(cancelled(ctx, warnings));
            }
            sweep?;
        }
        let admitted = queue.admit_observed(request, Wait::Until(limit), &interrupt, &mut observe);
        if interrupt.requested() {
            return Ok(cancelled(ctx, warnings));
        }
        if let Some(Err(why)) = &lane {
            warnings.extend(builds::not_shared(&work.loaded.config, why));
        }
        let mut lease =
            admitted.map_err(|fault| queue_fault(ctx.admission.not_admitted(&asked.run, fault)))?;
        warnings.append(&mut lease.not_ended);
        Ok(Continue(Grant {
            waited,
            lease,
            lane,
            interrupt,
            asked,
        }))
    }

    fn target(&self) -> &str {
        match self.work.picked.targets.as_slice() {
            [target] => target,
            _ => "run:targets",
        }
    }

    fn take_lane(
        &self,
        request: &Request,
        target: &str,
        waited: &mut bool,
    ) -> Result<(Interrupt, Instant, BuildLane), Failure> {
        let (ctx, home, queue, work) = (self.ctx, self.home, self.queue, self.work);
        let timeout =
            fastgate_run::session::start_budget(&work.loaded.config, &work.picked.targets);
        let interrupt = Interrupt::catch().map_err(output_fault)?;
        // The target's timeout covers the wait for a lane and the one in the queue together.
        let limit = StartWait::deadline_after(timeout)?;
        // The run takes its lane first, because it must know where it builds before it asks for
        // memory, and because cores that it held in a wait for a lane would be missing in the lane.
        let shares = builds::shares(&work.loaded.config, &work.picked.targets, work.checkout);
        let mut waits = |reason| {
            *waited = true;
            ctx.admission.observe_lane(&request.run, target, reason);
            !interrupt.requested()
        };
        let asks = (request, limit);
        let lane = shares.then(|| {
            let _wait = fastgate_base::trace::span("lane_wait");
            builds::take_lane((home, queue), work, asks, &mut waits)
        });

        Ok((interrupt, limit, lane))
    }

    fn plan(&self, grant: &mut Grant) -> Result<(WorkerPlan, File), Failure> {
        let (ctx, queue, work, lease) = (self.ctx, self.queue, self.work, &grant.lease);
        if let Some(live) = ctx.live {
            // It only stands in a line at the end, so a run goes on without it.
            let maximum = queue.maximum_threads(lease).ok();
            live.granted(lease.memory(), lease.threads(), maximum);
            live.stopped_by(grant.interrupt.flag());
            // Only a view reads it, so a run goes on without it.
            if let Ok(board) = queue.store.board(lease.run()) {
                live.share(board);
            }
        }
        let answered = work.answered.cloned().unwrap_or_default();
        look::tell(ctx, work, &answered);

        let _setup = fastgate_base::trace::span("run_setup");
        funding::reserve(
            work.loaded,
            &work.picked.targets,
            work.filter,
            &mut grant.lease,
        )?;
        let plan = WorkerPlan::Run {
            targets: work.selection.to_vec(),
            coordinator: None,
            peaks_only: !ctx.live.is_some_and(|live| live.observes()),
            retryable: self.repeats(&grant.lease),
            borrows: false,
            lane: grant.lane.as_ref().map(|lane| {
                lane.as_ref()
                    .map(|held| held.lane.clone())
                    .map_err(Clone::clone)
            }),
            answered,
            seen: work.picked.seen.clone(),
        };
        let output =
            crate::frame::worker::Recipe::new(work.loaded, &queue.limits, &work.picked.rust_scopes)
                .bind(&plan)
                .and_then(|recipe| recipe.report(c"fastgate-report"))
                .map_err(output_fault)?
                .into_file();
        Ok((plan, output))
    }

    fn supervise(
        &self,
        mut grant: Grant,
        role: Role,
        history: Option<WorkloadHistory>,
        mut warnings: Vec<Diagnostic>,
    ) -> Result<Outcome, Failure> {
        let (ctx, work) = (self.ctx, self.work);
        let (plan, output) = self.plan(&mut grant)?;
        let mut peaks = vec![None; work.picked.targets.len()];
        fastgate_base::trace::record_worker_process();
        let ended = supervised(
            ctx,
            &mut grant.lease,
            &output,
            (self.home, work),
            (&plan, role),
            &grant.interrupt,
            &mut peaks,
        );
        if let Some(live) = ctx.live {
            live.held(grant.lease.widths());
        }
        if !ended.as_ref().is_ok_and(Supervised::green) {
            let lease = (&grant.lease, Stands::Outside);
            let stopped = grant.interrupt.requested();
            warnings.extend(work.settle_open_ends(self.home, lease, stopped));
        }
        let finished = match ended? {
            Supervised::Ended(finished, interrupted, cleanup) => (finished, interrupted, cleanup),
            Supervised::Interrupted(fault) => {
                warnings.push(*fault);
                return Ok(interrupted_outcome(ctx, &warnings));
            }
        };
        // An audit renders its own report. Keep the cleanup diagnostics alongside the
        // supervised output so it can distinguish them from failures inside the target.
        let cleanup = if work.audit {
            finished.2.clone()
        } else {
            Vec::new()
        };
        let outcome = self.conclude(grant, history, finished, output, peaks, warnings)?;
        Ok(outcome.diagnostics(cleanup))
    }

    fn conclude(
        &self,
        grant: Grant,
        history: Option<WorkloadHistory>,
        finished: (Box<Finished>, bool, Vec<Diagnostic>),
        output: File,
        peaks: Vec<Option<u64>>,
        mut warnings: Vec<Diagnostic>,
    ) -> Result<Outcome, Failure> {
        super::sweep_after_worker(&finished.0, &mut warnings);
        let config = &self.work.loaded.config;
        let limit = fastgate_run::session::start_budget(config, &self.work.picked.targets);
        let stopped = forecast::Stopped {
            queue: self.queue,
            asked: &grant.asked,
            lease: &grant.lease,
            history: history.as_ref(),
            width: super::width(self.work.loaded, &self.work.picked.targets),
        };
        let next_ask = stopped.teach(&finished.0, limit, || {
            let place = (self.home, self.work.project, self.work.loaded);
            crate::commands::open_ends::stopped_extras(place, grant.lease.run())
        });
        let clean = !finished.1 && finished.2.is_empty();
        if let Some(raise) = self.raise(&stopped, &finished.0, &grant.interrupt, clean) {
            drop(grant);
            return self.repeat(Turn::Repeat(raise));
        }
        let mut settled = finish(
            self.ctx,
            output,
            (&finished.0, finished.1, finished.2),
            warnings,
            self.work.picked.targets.iter().zip(peaks),
            next_ask,
        )?;
        if matches!(finished.0.ended, fastgate_queue::Ended::Retired(_)) {
            settled.outcome = settled
                .outcome
                .field("admission", crate::runview::output::admission(&grant.lease));
        }
        if self.again == Again::Any
            && clean
            && !grant.interrupt.requested()
            && let Some(report) = settled.outcome.supervised_output().filter(|p| p.exit == 3)
            && let Some(check) = Confirmation::of(
                &super::last_round::document(self.ctx, report)?,
                &self.work.loaded.config,
            )
        {
            drop(grant);
            return self.repeat(Turn::Confirm(check));
        }
        self.renew_extras(&stopped, &finished.0);
        self.report(&grant.lease, history, *finished.0, settled)
    }

    /// A green run keeps its groups without extra tests for longer, while they would not fit.
    fn renew_extras(&self, ran: &forecast::Stopped<'_>, finished: &Finished) {
        let green = matches!(&finished.ended, fastgate_queue::Ended::Exited(end) if end.success());
        if green && !self.work.audit {
            let place = (self.home, self.work.project, self.work.loaded);
            let peak = finished.measured.map(|run| run.peak);
            let targets = &self.work.picked.targets;
            crate::commands::open_ends::renew_extras(place, targets, || ran.extras_fit(peak));
        }
    }

    fn repeats(&self, lease: &Lease) -> bool {
        let inside = self.queue.child_memory_budget().is_some();
        self.again
            .after_memory_stop(lease.unsplit.is_some(), inside)
    }

    /// What the work asks for that runs once more in the place of this one. `None` when its memory
    /// limit did not stop it, when a test had failed before that, or when no more is to be had.
    fn raise(
        &self,
        stopped: &forecast::Stopped<'_>,
        finished: &Finished,
        interrupt: &Interrupt,
        clean: bool,
    ) -> Option<forecast::Raise> {
        let green = matches!(&finished.ended, fastgate_queue::Ended::Exited(end) if end.success());
        if green || !self.repeats(stopped.lease) {
            return None;
        }
        // Only this question reads the notes, so they go after every end that can have left some.
        let place = (self.home, self.work.project);
        let failed = crate::commands::open_ends::failed::take(place, stopped.lease.run().as_str());
        if !forecast::Raise::allowed(clean, !failed.is_empty(), interrupt.requested()) {
            return None;
        }
        if finished.retry_recipe_on_disk() {
            return Some(forecast::Raise::recipe(stopped.lease.most_memory()));
        }
        finished.stopped_at_cap().then(|| stopped.again()).flatten()
    }

    /// Recheck passes under the same checkout lock after releasing the old lease and lane.
    fn repeat(&self, turn: Turn) -> Result<Outcome, Failure> {
        let run_id = super::super::new_run_id(std::time::SystemTime::now());
        let mut picked = self.work.picked.clone();
        picked.targets = self.work.selection.to_vec();
        let work = Work {
            run_id: &run_id,
            picked: &picked,
            answered: None,
            ..*self.work
        };
        let mut answered = work.look(self.home, self.queue, |_| {});
        if let Turn::Confirm(check) = &turn {
            check.require_fresh(&mut answered);
        }
        let mut why = None;
        if let Turn::Repeat(raise) = &turn {
            answered.confirming = true;
            why = Some(raise.said("the run"));
        }
        super::super::show_run(self.ctx, work.stream(self.home), true);
        let paired = (self.home, self.queue);
        let next = super::round(self.ctx, paired, &work, answered, None, turn);
        // A repeat that could not start would leave the stop before it untold.
        let next = next.map_err(|mut failure| {
            failure.0.extend(why);
            failure
        })?;
        next.continue_value().ok_or_else(super::unleased)
    }

    fn report(
        &self,
        lease: &Lease,
        history: Option<WorkloadHistory>,
        finished: Finished,
        Settled {
            outcome,
            mut timings,
            judged,
            ends,
        }: Settled,
    ) -> Result<Outcome, Failure> {
        let (ctx, home, work) = (self.ctx, self.home, self.work);
        let _report = fastgate_base::trace::span("report");
        work.keep_ends(home, &ends);
        if !work.audit {
            let ran = (work.picked.targets.as_slice(), lease.held_threads());
            forecast::record(history, &finished, judged, ran, lease);
        }
        if let Some(timing) = &mut timings
            && let [target] = work.picked.targets.as_slice()
        {
            timing.memory = crate::commands::insights::memory_sample(
                target,
                fastgate_analytics::insights::UnitKind::Test,
                lease.runner_memory(),
                &finished,
            );
        }
        let waits = finished.handoff_wait.map(|mut wait| {
            let redactor = fastgate_run::session::run_redactor(&work.loaded.config, work.filter);
            wait.reason = redactor.apply(&wait.reason);
            (lease.run().clone(), wait)
        });
        let outcome = with_handoff_waits(ctx, outcome, waits.into_iter().collect())?;
        if !work.audit {
            keep_timings(ctx, home, work, &outcome, timings.into_iter().collect());
        }
        Ok(outcome)
    }
}

fn cancelled(ctx: &Ctx<'_>, warnings: &mut Vec<Diagnostic>) -> ControlFlow<Outcome, Grant> {
    warnings.push(Diagnostic::error(
        &code::CANCELLED,
        "the run was interrupted before it started",
    ));
    Break(interrupted_outcome(ctx, warnings))
}

#[cfg(test)]
mod tests {
    use super::{Again, Turn, forecast::Raise};

    /// A memory stop is followed by one more round at most, and never by a third one.
    #[test]
    fn only_the_first_round_of_a_run_with_its_own_limit_repeats_after_a_memory_stop() {
        let raise = Raise {
            had: 1,
            least: 2,
            split: false,
            recipe_on_disk: false,
            fewer: None,
        };
        // Whether it repeats on its own limit, on that of another run, and on a smaller share.
        for (turn, audit, expected) in [
            (Turn::First, false, [true, false, true]),
            (Turn::First, true, [false, false, true]),
            (Turn::Last, false, [false, false, true]),
            (Turn::Repeat(raise), false, [false, false, false]),
        ] {
            let again = Again::of(&turn, audit);
            let found = [(false, false), (false, true), (true, true)]
                .map(|(small, inside)| again.after_memory_stop(small, inside));
            assert_eq!(found, expected, "audit: {audit}");
        }
    }
}

#[test]
fn a_recipe_retry_runs_on_disk_and_has_no_second_retry() {
    let retry = forecast::Raise::recipe(1024);
    assert!(
        retry
            .said("the run")
            .cause
            .contains("recipe folders on disk")
    );
    let again = Again::of(&Turn::Repeat(retry), false);
    assert!(!again.after_memory_stop(true, false));
    assert!(!again.after_memory_stop(false, false));
}
