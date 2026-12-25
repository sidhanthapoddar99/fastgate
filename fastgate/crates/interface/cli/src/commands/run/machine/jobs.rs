//! Dispatch selected targets inside the supervisor's one verified queue lease.

mod parallel;
mod reports;
mod share;
mod suites;
#[cfg(test)]
mod tests;

use super::{Ctx, Failure, Home, Lease, Outcome, Work, fault, output_fault};
use crate::frame::events::worker::{Channel, Client};
use crate::frame::{TargetJob, WorkerPlan, worker::Recipe};
use fastgate_base::RunId;
use fastgate_base::sync::lock;
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_exec::process::capture::{Failed, ObservedExit, ObservedRun, Retired, Session};
use fastgate_queue::launch::Interrupt;
use fastgate_run::session::graph::{Graph, steps};
use fastgate_workspace::config::{JobId, RunKind};
use std::sync::{Mutex, OnceLock};
use std::{fs::File, process::Command};

pub(super) fn select(work: &Work<'_>) -> Result<Graph<RunId>, String> {
    let config = &work.loaded.config;
    let graph = Graph::select(
        &config.graph,
        &work.picked.targets,
        work.filter,
        work.fail_fast,
    )
    .map_err(|target| format!("the selected target `{target}` has no graph"))?;
    if work
        .picked
        .targets
        .iter()
        .map(String::as_str)
        .chain(graph.nodes().map(JobId::run_name))
        .any(|name| {
            (config.external.iter())
                .any(|external| external.targets.iter().any(|target| target == name))
        })
    {
        return Err("serial execution preserves the shared external resources".into());
    }
    if !fastgate_link::Link::host().checks_peer()
        && graph.nodes().any(|id| {
            config.runs[id.run_name()].resources.iter().any(|name| {
                work.loaded.project.resource[name].value.share
                    == fastgate_workspace::config::keys::resource::Share::Run
            })
        })
    {
        return Err("serial execution keeps shared services with their verified owner".into());
    }
    if work.audit
        && !config
            .recipes
            .needed(graph.nodes().map(JobId::run_name))
            .is_empty()
    {
        return Err("serial execution watches what recipes open for --reads".into());
    }
    let steps = steps(&config.graph, &work.picked.targets, work.filter);
    if steps
        .iter()
        .any(|name| !config.steps[*name].outputs.is_empty())
        || (!steps.is_empty()
            && (work.picked.targets.len() == 1
                || steps
                    .iter()
                    .any(|name| fastgate_run::session::shared_paths(&config.steps[*name])))
            && verify_serial_recipe(work).is_ok())
    {
        return Err(format!(
            "serial execution preserves the shared preparation for {}",
            steps.join(", ")
        ));
    }
    Ok(graph)
}

pub(super) fn max_width(work: &Work<'_>, graph: &Graph<RunId>) -> u32 {
    graph
        .nodes()
        .map(|id| {
            let run = &work.loaded.config.runs[id.run_name()];
            fastgate_run::width::width_beside(&run.kind, work.loaded.copy_width(run))
        })
        .fold(0, u32::saturating_add)
}

pub(super) fn verify_serial_recipe(work: &Work<'_>) -> Result<(), Failure> {
    fastgate_run::session::graph::verify_serial_recipe(
        &work.loaded.config.graph,
        &work.picked.targets,
        None,
        work.filter,
    )?;
    Ok(())
}

pub(super) fn dispatch(
    ctx: &Ctx<'_>,
    home: &Home,
    lease: &Lease,
    limits: &fastgate_schedule::Limits,
    work: &Work<'_>,
    graph: Graph<RunId>,
) -> Result<Outcome, Failure> {
    let driver = {
        let _setup = fastgate_base::trace::span("run_setup");
        let interrupt = Interrupt::catch_coordinator().map_err(output_fault)?;
        let parent = super::worker_unit(lease)?;
        // Targets run side by side only in a unit whose nested units retire apart. A lease held in a
        // unit its launcher keeps, a session or a Job, nests each target's own unit in it, so the
        // host's backend says whether they retire apart.
        let parallel = match parent.as_ref() {
            Some(unit) => unit.parallel(),
            None => lease.held_unit()? && fastgate_exec::isolation::host::declared(false).parallel,
        };
        let capture = {
            let _scope = fastgate_base::trace::span("coordinator_scope_start");
            Session::under(parent.as_ref(), |path| {
                lease.register_scratch(path).map_err(|fault| fault.cause)
            })
            .map_err(capture_fault)?
        };
        let forward = Mutex::new(
            ctx.event_address
                .and_then(|address| Client::open(address, work.run_id, None)),
        );
        Driver {
            ctx,
            home,
            lease,
            limits,
            recipe: OnceLock::new(),
            work,
            capture,
            interrupt,
            stop: Mutex::new(None),
            forward,
            // Without a cgroup, capture serializes to keep the retirement attribution exact.
            // A gate may have given threads to another run before this rung.
            width: match super::is_gate(lease) {
                true => lease.threads_left(),
                false => lease.threads(),
            },
            parallel,
        }
    };
    driver.parallel(graph)
}

struct Driver<'a, 'run> {
    ctx: &'a Ctx<'a>,
    home: &'a Home,
    limits: &'a fastgate_schedule::Limits,
    /// The seal each leaf's report binds to its job. Its inputs are fixed for the run, so the
    /// first leaf to start computes it and the rest reuse it, and a run whose targets all keep
    /// their passes never computes it.
    recipe: OnceLock<Recipe>,
    lease: &'a Lease,
    work: &'a Work<'run>,
    capture: Session,
    interrupt: Interrupt,
    forward: Mutex<Option<Client>>,
    stop: Mutex<Option<RunId>>,
    width: u32,
    parallel: bool,
}

impl Driver<'_, '_> {
    fn parts(&self, target: &str) -> Option<&[String]> {
        match &self.work.loaded.config.runs.get(target)?.kind {
            RunKind::Parts(parts) => Some(parts),
            _ => None,
        }
    }

    fn stop_for(&self, run: &RunId) -> bool {
        self.interrupt.requested()
            || lock(&self.stop)
                .as_ref()
                .is_some_and(|trigger| trigger != run)
    }

    /// Why a worker was stopped, when its own target gave no reason.
    fn stopped_by(&self) -> String {
        let why = match self.interrupt.requested() {
            true => "the run was interrupted",
            false => "another target could not run",
        };
        format!("stopped, because {why}")
    }

    fn trigger(&self, run: &RunId) -> bool {
        lock(&self.stop).get_or_insert_with(|| run.clone()) == run
    }

    fn packet(&self, job: &TargetJob, report: File, exit: u8) -> Result<reports::Packet, Failure> {
        let packet = reports::Packet::read(report, (&job.run, &job.target), exit)?;
        exact_leaf(packet, job.part.as_deref())
    }

    /// Shows what a worker saw, `seen`, in the live view, or sends it on to the foreground that
    /// draws this run. `run` is the worker's, `None` for what this process does itself.
    fn publish(&self, run: Option<&RunId>, seen: crate::frame::events::seen::Seen) {
        if let Some(live) = self.ctx.live {
            live.observe(run.map(RunId::as_str), seen);
        } else if let Some(client) = lock(&self.forward).as_mut() {
            client.send(seen);
        }
    }
}

/// `packet`, when it reports exactly the leaf it was asked for: the whole target, or `part`.
fn exact_leaf(packet: reports::Packet, part: Option<&str>) -> Result<reports::Packet, Failure> {
    if packet.has_target() && !reports::exact_leaf(&packet.worker, part, packet.exit) {
        return Err(fault("the worker did not report its exact leaf"));
    }
    Ok(packet)
}

pub(super) fn capture_fault(error: Failed) -> Failure {
    match error {
        Failed::Refused(fault) | Failed::NoRoom(fault) => fault.into(),
        other => fault(format!(
            "the selected worker could not be verified: {other:?}"
        )),
    }
}
