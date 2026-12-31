//! The gate's worker, from its start until its report is settled.

use super::admission::{Before, Learns};
use super::{Coordinator, io_fault, settle};
use crate::commands::gate::report::{Report, Step};
use crate::commands::open_ends::failed::{self, Failed};
use crate::commands::run;
use crate::frame::events::worker::Channel;
use crate::frame::spec::Failure;
use fastgate_cache::graph::stopped_everywhere;
use fastgate_diag::Diagnostic;
use fastgate_queue::Lease;
use fastgate_queue::history::MeasuredRun;
use fastgate_queue::launch::{Interrupt, Role, StartWait};
use std::io::Write;
use std::time::Duration;

/// Why a gate worker asks the supervisor for another round.
pub(super) enum Retry {
    Memory(Box<Before>),
    Confirm,
    ServiceReservation,
}

impl Coordinator<'_, '_> {
    /// Runs the worker to its end and settles its report. A worker that was stopped at its own memory
    /// limit, or whose late-starting check needs a service reservation, asks for another round.
    pub(super) fn launch_worker(
        &self,
        (lease, plan): (&mut Lease, &crate::frame::WorkerPlan),
        (timeout, interrupt): (Duration, &Interrupt),
        (report, warnings): (&mut Report, &mut Vec<Diagnostic>),
        mut learns: Learns<'_>,
    ) -> Result<Option<Retry>, Failure> {
        // Only the inherited stdout handle reaches the worker. It first holds what the tools told this
        // gate so far, and the worker's report goes on after it.
        let mut capture = tempfile::tempfile().map_err(io_fault)?;
        let known = crate::languages::answers();
        capture.write_all(&known).map_err(io_fault)?;
        let writer = capture.try_clone().map_err(io_fault)?;
        let channel = (report.shown.as_ref()).and_then(|shown| shown.channel(lease));
        let address = channel.as_ref().map(Channel::address);
        let mut worker = crate::frame::worker_args(lease, plan, address).map_err(io_fault)?;
        worker
            .words
            .splice(1..1, crate::commands::gate::git_target::handoff_args());
        let launched = lease.run_to_end(
            &worker.words,
            StartWait::For(timeout),
            (Role::Gate, interrupt),
            |command| {
                command.stdout(writer).stderr(std::process::Stdio::null());
            },
            |started| {
                if let Some(channel) = channel {
                    channel.observe(started);
                }
                |_: &std::path::Path| {}
            },
        );
        if let Some(origin) = &mut report.origin {
            origin.held(lease.widths());
        }
        if let Ok(Some(finished)) = &launched {
            run::sweep_after_worker(finished, warnings);
        }
        report.await_stages();
        let finished = launched.as_ref().ok().and_then(Option::as_ref);
        let place = (self.home, self.project, &self.inputs.loaded);
        let mut stop = finished.and_then(|finished| learns.stop(lease, finished, place));
        let measured = finished.and_then(|run| {
            let exit = crate::commands::gate::retirement::queued(&run.ended, run.left)?;
            let sample = MeasuredRun::judged(run, exit.into())?;
            Some((exit, run.kernel_memory_peak, sample))
        });
        let capture = (capture, known.len() as u64);
        // The worker's verdicts settle from its report before its servers retire, so neither a slow
        // cleanup nor an interrupt during it changes them, and a failed cleanup adds to them.
        let settled = settle::settle(report, capture, launched, interrupt, lease.most_memory());
        let mut failed = Vec::new();
        if report.exit() != 0 || settled.is_err() {
            failed = self.failed(lease);
        }
        if settled.is_err() {
            report.tell_failed(&failed);
        }
        let stopped = stop.is_some() || interrupt.requested();
        let cleanup = crate::commands::resources::recovery::finish(lease, place, stopped);
        if stop.is_some() && !report.is_red() && failed.is_empty() {
            stopped_everywhere(self.home, self.project, lease.run().as_str());
        }
        let can_repeat = settled.is_ok()
            && cleanup.is_ok()
            && !report.is_red()
            && failed.is_empty()
            && !interrupt.requested();
        if report.needs_service_reservation && can_repeat {
            if learns.service_retries < 2 {
                return Ok(Some(Retry::ServiceReservation));
            }
            return Err(super::fault(
                "a check with a service needed a fresh reservation while files kept changing",
            ));
        }
        if can_repeat && report.confirm(&self.inputs.loaded.config) {
            return Ok(Some(Retry::Confirm));
        }
        if can_repeat && report.exit() == 0 && lease.external_memory() > 0 {
            let whole = crate::commands::resources::funding::whole_services(
                &self.inputs.loaded,
                &report.service_targets(),
            );
            lease.confirm_service_use(&whole);
        }
        let again = stop.as_mut().and_then(|stop| stop.again.take());
        if let Some(stopped) = again
            && settled.is_err()
            && run::Raise::allowed(
                cleanup.is_ok(),
                report.is_red() || !failed.is_empty(),
                interrupt.requested(),
            )
        {
            report.add([stopped.said()]);
            return Ok(Some(Retry::Memory(Box::new(stopped))));
        }
        let twice = learns.before.is_some();
        if let Some((exit, peak, sample)) = measured.filter(|_| settled.is_ok() && cleanup.is_ok())
        {
            run::record_disk(lease, report.disk_jobs(), peak, &sample);
            if exit == 0 {
                learns.green(lease, sample, report);
            }
        }
        let settled = settled.map_err(|failure| stop.map_or(failure, |stop| stop.fault(twice)));
        match (settled, cleanup) {
            (Ok(()), cleanup) => cleanup.map(|()| None),
            (Err(failure), Ok(())) => Err(failure),
            (Err(mut failure), Err(cleanup)) => {
                failure.0.extend(cleanup.0);
                Err(failure)
            }
        }
    }

    /// What failed in the worker that held `lease`, each on its rung. Its notes are gone then.
    fn failed(&self, lease: &Lease) -> Vec<(Step, Failed)> {
        let place = (self.home, self.project);
        let failed = failed::take(place, lease.run().as_str());
        let targets = &self.inputs.loaded.config.model.targets;
        let step = |failed: &Failed| {
            let rung = targets.get(&failed.target)?.rung;
            Step::ALL
                .into_iter()
                .find(|step| step.units().contains(&rung))
        };
        let failed = failed.into_iter();
        failed
            .filter_map(|failed| Some((step(&failed)?, failed)))
            .collect()
    }
}
