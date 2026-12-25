//! Launch a starter under a new lease or verify the lease this process already holds.

use super::super::{checkout, disks, log_flag, machine};
use super::{Plan, Role};
use crate::frame::spec::{Failure, Outcome};
use crate::runview::EmptyPlan;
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
            let _hold = {
                let _setup = fastgate_base::trace::span("run_setup");
                checkout::hold(self.work.checkout, || self.work.again(self.work.selection))?
            };
            return machine::launch(self.ctx, self.home, &queue, &self.work, tracked).map(Break);
        };
        let checkout = self.verify_worker(&queue, &lease)?;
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
            live.granted(lease.memory(), lease.threads());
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
