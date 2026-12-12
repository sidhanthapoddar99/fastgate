//! Dispatch selected targets inside the supervisor's one verified queue lease.

mod build_width;
mod folders;
mod parallel;
mod reports;
mod share;

use super::{Ctx, Failure, Home, Lease, Outcome, Work, fault, output_fault};
use crate::frame::events::worker::{Channel, Client};
use crate::frame::{TargetJob, WorkerPlan, worker::Recipe};
use fastgate_base::RunId;
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_exec::process::{
    capture::{Failed, ObservedExit, ObservedRun, Retired, Session},
    owned::WorkPhase,
};
use fastgate_queue::launch::Interrupt;
use fastgate_run::session::graph::Graph;
use fastgate_workspace::config::{JobId, RunKind};
use std::sync::Mutex;
use std::{fs::File, process::Command};

pub(super) fn select(work: &Work<'_>) -> Result<Graph<RunId>, String> {
    let mut graph = Graph::select(
        &work.loaded.config.graph,
        &work.picked.targets,
        work.filter,
        work.fail_fast,
    )
    .map_err(|target| format!("the selected target `{target}` has no graph"))?;
    let config = &work.loaded.config;
    if work
        .picked
        .targets
        .iter()
        .chain(graph.nodes().filter_map(|id| match id {
            JobId::Part { name, .. } | JobId::Target(name) => Some(name),
            JobId::Step(_) | JobId::Prepare(_) => None,
        }))
        .any(|name| {
            config
                .external
                .iter()
                .any(|external| external.targets.contains(name))
        })
    {
        return Err("serial execution preserves the shared external resources".into());
    }
    let steps: Vec<_> = graph
        .nodes()
        .filter_map(|id| match id {
            JobId::Step(name) => Some(name.as_str()),
            _ => None,
        })
        .collect();
    if steps.is_empty() {
        return Ok(graph);
    }
    if steps
        .iter()
        .any(|name| !config.steps[*name].outputs.is_empty())
        || verify_serial_recipe(work).is_ok()
    {
        return Err(format!(
            "serial execution preserves the shared preparation for {}",
            steps.join(", ")
        ));
    }
    graph
        .prepare_in_leaves()
        .map_err(|_| "the selection could not prepare locally".to_owned())?;
    Ok(graph)
}

pub(super) fn max_width(work: &Work<'_>, graph: &Graph<RunId>) -> u32 {
    graph
        .nodes()
        .filter_map(|id| {
            let (target, part) = parallel::leaf(id).ok()?;
            let run = &work.loaded.config.runs[part.unwrap_or(target)];
            Some(fastgate_run::width::leaf_width(&run.kind).1)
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
            work,
            capture,
            interrupt,
            stop: Mutex::new(None),
            forward,
            // Without a cgroup, capture serializes to keep the retirement attribution exact.
            width: lease.threads(),
            parallel,
            groups: fastgate_lang_rust::builds::group::together(
                &work.loaded.config,
                &work.picked.targets,
            ),
        }
    };
    driver.parallel(graph)
}

struct Driver<'a, 'run> {
    ctx: &'a Ctx<'a>,
    home: &'a Home,
    limits: &'a fastgate_schedule::Limits,
    lease: &'a Lease,
    work: &'a Work<'run>,
    capture: Session,
    interrupt: Interrupt,
    forward: Mutex<Option<Client>>,
    stop: Mutex<Option<RunId>>,
    width: u32,
    parallel: bool,
    /// The selected members of each Rust group that builds together in this run.
    groups: Vec<Vec<String>>,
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
            || self
                .stop
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
                .is_some_and(|trigger| trigger != run)
    }

    fn trigger(&self, run: &RunId) -> bool {
        self.stop
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_or_insert_with(|| run.clone())
            == run
    }

    fn packet(&self, job: &TargetJob, report: File, exit: u8) -> Result<reports::Packet, Failure> {
        let packet = reports::Packet::read(report, (&job.run, &job.target), exit)?;
        exact_leaf(packet, job.part.as_deref())
    }

    /// Shows what a worker saw, `seen`, in the live view, or sends it on to the foreground that
    /// draws this run.
    fn publish(&self, run: &RunId, seen: crate::frame::events::seen::Seen) {
        if let Some(live) = self.ctx.live {
            live.observe(Some(run.as_str()), seen);
        } else if let Some(client) = self
            .forward
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_mut()
        {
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
        Failed::Refused(fault) => fault.into(),
        other => fault(format!(
            "the selected worker could not be verified: {other:?}"
        )),
    }
}
