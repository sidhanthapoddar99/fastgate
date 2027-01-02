//! Launch a starter under a new lease or verify the lease this process already holds.

use super::super::{checkout, disks, log_flag, machine};
use super::{Plan, Role};
use crate::commands::resources::funding;
use crate::frame::spec::{Failure, Outcome};
use crate::runview::EmptyPlan;
use crate::selection::asked::Asked;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_queue::{Lease, Queue};
use std::borrow::Cow;
use std::ops::ControlFlow::{self, Break, Continue};
use std::path::{Path, PathBuf};

pub(super) struct Ready<'a> {
    pub(super) id: Cow<'a, str>,
    pub(super) machine: Option<machine::Reserved>,
    pub(super) nothing: Option<EmptyPlan>,
    pub(super) tracked: Option<Vec<String>>,
}

impl<'a> Plan<'a> {
    pub(super) fn open_machine(
        &self,
        nothing: Option<EmptyPlan>,
        tracked: Option<Vec<String>>,
    ) -> Result<ControlFlow<Outcome, Ready<'a>>, Failure> {
        if nothing.is_some() {
            return Ok(Continue(Ready {
                id: Cow::Borrowed(self.work.run_id),
                machine: None,
                nothing,
                tracked,
            }));
        }
        let (mut queue, lease) = self.open_queue()?;
        let Some(lease) = lease else {
            if self.role.is_worker() {
                return Err(machine::unleased());
            }
            return self.launch(&queue, tracked).map(Break);
        };
        let checkout = self.verify_worker(&queue, &lease)?;
        let work = &self.work;
        funding::inherit(work.loaded, &lease);
        funding::load_service_memory(
            work.loaded,
            &work.picked.targets,
            work.filter,
            lease.store(),
            work.project.as_str(),
        );
        let id = match self.run_id(&queue, &lease)? {
            Break(outcome) => return Ok(Break(outcome)),
            Continue(id) => id,
        };
        let machine = self.reserve(&mut queue, lease, &checkout)?;
        Ok(Continue(Ready {
            id,
            machine: Some(machine),
            nothing,
            tracked,
        }))
    }

    fn launch(&self, queue: &Queue, tracked: Option<Vec<String>>) -> Result<Outcome, Failure> {
        let _hold = {
            let _setup = fastgate_base::trace::span("run_setup");
            checkout::hold(self.work.checkout, || self.work.again(self.work.selection))?
        };
        let mut next = machine::launch(
            self.ctx,
            self.home,
            queue,
            &self.work,
            tracked,
            machine::Turn::First,
        )?;
        loop {
            next = match next {
                Continue(outcome) => return Ok(outcome),
                Break(grant) => self.after_wait(grant)?,
            };
        }
    }

    /// Still under the checkout lock, before starting a worker. Answers,
    /// reservations and the worker's sealed plan must all refer to one selection.
    fn after_wait(&self, grant: Box<machine::Grant>) -> Result<machine::Attempt, Failure> {
        if let Some(live) = self.ctx.live {
            live.again("a file changed while the run waited, so it chose its work again");
        }
        // The starter already entered the session. Do not replace the process holding the lease.
        let current = crate::selection::load(self.args)?;
        let loaded = &current;
        if loaded.root != self.work.loaded.root
            || loaded.config.project_id != self.work.loaded.config.project_id
        {
            return Err(machine::fault("the project changed during admission"));
        }
        let checkout = self.work.checkout;
        let asked = Asked::of(self.args, loaded)?;
        let mut selected = super::select(self.ctx, (self.args, &asked), loaded, checkout)?;
        let (tracked, nothing) = (selected.tracked.take(), selected.nothing.take());
        let commit = super::head_of(checkout);
        let plan = self.revised(loaded, &selected, commit.as_deref());
        let stream = plan.work.stream(self.home);
        let place = (self.home, plan.work.project, plan.work.commit);
        super::origin(self.ctx, loaded, checkout, &selected, place);
        super::super::show_run(self.ctx, stream, false);
        if let Some(why) = nothing {
            drop(grant);
            return plan
                .start(Ready {
                    id: Cow::Borrowed(plan.work.run_id),
                    machine: None,
                    nothing: Some(why),
                    tracked,
                })
                .map(Continue);
        }
        let (queue, _) = plan.open_queue()?;
        let turn = machine::Turn::Reselected(grant);
        machine::launch(self.ctx, self.home, &queue, &plan.work, tracked, turn)
    }

    fn revised<'b>(
        &'b self,
        loaded: &'b fastgate_workspace::config::Loaded,
        selected: &'b super::Selected<'b>,
        commit: Option<&'b str>,
    ) -> Plan<'b> {
        let work = machine::Work {
            loaded,
            selection: &selected.picked.targets,
            picked: &selected.picked,
            filter: selected.filter.as_ref(),
            rerun: &selected.rerun,
            fail_fast: selected.fail_fast,
            reuse: super::reuse::asked(self.args, &loaded.config).then_some(self.args),
            commit,
            ..self.work
        };
        Plan {
            work,
            max_output: selected.max_output,
            ..*self
        }
    }

    fn open_queue(&self) -> Result<(Queue, Option<Lease>), Failure> {
        let _setup = fastgate_base::trace::span("run_setup");
        let mut queue = crate::commands::queue::open_for(self.home, &self.work.loaded.reserve)?;
        queue
            .disk_paths
            .extend(disks::logs(self.work.loaded, log_flag(self.args)));
        let lease = match self.role {
            Role::Target { .. }
            | Role::Worker {
                coordinator: Some(_),
                ..
            } => queue.enclosing()?,
            _ => queue.enclosing_for_run(self.role.is_worker())?,
        };
        Ok((queue, lease))
    }

    fn verify_worker(&self, queue: &Queue, lease: &Lease) -> Result<PathBuf, Failure> {
        if let Some(live) = self.ctx.live {
            // The run that this one is part of has the threads.
            live.granted(lease.memory(), lease.threads(), None);
        }
        let _verify = fastgate_base::trace::span("worker_verify");
        if self.role.is_worker() {
            machine::stop_on_cancel(lease)?;
        } else {
            self.work.open_ends(self.home, lease).end_at_stop();
        }
        if self.work.write_cap.is_some() && !self.role.is_worker() {
            return Err(Diagnostic::error(
                &code::CANNOT_START,
                "a write cap requires a new run lease",
            )
            .into());
        }
        self.role.verify_recipe(&self.work, &queue.limits, lease)?;
        machine::verify_scope(
            lease,
            (self.work.loaded, self.work.checkout),
            self.work.project,
        )
    }

    fn run_id(
        &self,
        queue: &Queue,
        lease: &Lease,
    ) -> Result<ControlFlow<Outcome, Cow<'a, str>>, Failure> {
        match self.role {
            Role::Starter => Ok(Continue(Cow::Borrowed(self.work.run_id))),
            Role::Target { job, .. } => Ok(Continue(Cow::Borrowed(job.run.as_str()))),
            Role::Worker { coordinator, .. } => {
                let id = coordinator.map_or_else(|| lease.run(), |coordinator| &coordinator.run);
                let work = machine::Work {
                    run_id: id.as_str(),
                    ..self.work
                };
                if let Some(outcome) =
                    machine::coordinate(self.ctx, self.home, queue, lease, &work)?
                {
                    return Ok(Break(outcome));
                }
                fastgate_base::trace::set_role(fastgate_base::trace::ProcessRole::Worker);
                Ok(Continue(Cow::Owned(id.to_string())))
            }
        }
    }

    fn reserve(
        &self,
        queue: &mut Queue,
        lease: Lease,
        checkout: &Path,
    ) -> Result<machine::Reserved, Failure> {
        let work = &self.work;
        let job = self.role.job();
        let targets = &work.picked.targets;
        let outputs = job.map_or_else(
            || disks::selection(work.loaded, targets),
            |job| disks::job(work.loaded, job),
        )?;
        queue.disk_paths.extend(outputs);
        let width = job.map(|job| job.threads).or_else(|| {
            let [target] = targets.as_slice() else {
                return None;
            };
            // Any other target can use all that the run gets.
            let kind = &work.loaded.config.runs[target].kind;
            kind.one_thread().then_some(1)
        });
        let lease = queue.retain_outputs(lease, checkout)?;
        let mut reserved = machine::Reserved::new(
            lease,
            self.guard,
            self.role.is_worker(),
            width,
            queue.limits,
            (self.role.plan()).and_then(|plan| plan.gate_run_began_ms(work.started)),
        )?;
        reserved.place_builds(
            (job, self.role.plan()),
            self.home.root(),
            (work.loaded, work.checkout),
            targets,
        );
        Ok(reserved)
    }
}
