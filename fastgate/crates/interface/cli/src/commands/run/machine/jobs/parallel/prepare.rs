//! A shared attempt runs after reuse, beside the leaves that need no step: only the leaves
//! that need it wait for it. One worker runs it, started and stopped the way a leaf's worker is,
//! so its time limit, its stop and the proof that its tree ended reach only its own processes. Its
//! private staging folder lives as long as the coordinator's capture session.

use super::launch::{Launched, Watch};
use super::{
    Batch, Driver, Failed, Failure, ObservedExit, TargetJob, capture_fault, code, fault,
    output_fault, reports,
};
use crate::frame::LogDirectory;
use crate::frame::emit::{self, JobPacket};
use crate::frame::worker::SharedSteps;
use fastgate_base::RunId;
use fastgate_lang_rust::builds::turn::Suite;
use fastgate_run::session::{Prepared, graph::State};
use fastgate_workspace::config::{Config, JobId};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// The shared steps of a run, ready to start.
pub(super) struct Steps<'a> {
    recipe: &'a [String],
    staging: PathBuf,
    /// A leaf that needs them, whose selection their worker verifies.
    leaf: JobId,
    /// Whether they check their services afresh, because a leaf that needs them may reuse no
    /// pass. Only the coordinator holds the leaves' reuse snapshots, so it decides.
    fresh: bool,
}

/// What the shared steps left: the result the leaves that need them read, each step's report, and
/// what their worker said.
pub(super) type Completed = (Prepared, Vec<Value>, reports::Said);
pub(super) type Done = Result<Completed, Failure>;

/// Whether the leaf `id` may not start while the shared steps of `batch` run: it needs one of them.
pub(super) fn waits_for_steps(config: &Config, batch: &Batch, id: &JobId) -> bool {
    batch.preparing.is_some() && needs_steps(config, id)
}

/// Whether the leaf `id` needs a step, through its target or its part.
pub(super) fn needs_steps(config: &Config, id: &JobId) -> bool {
    let (target, _) = id.names();
    !config.runs[target].needs.is_empty() || !config.runs[id.run_name()].needs.is_empty()
}

impl Driver<'_, '_> {
    /// The recipe every ready leaf that needs steps shares, with its staging folder, when the run
    /// runs it once for them all.
    pub(super) fn shared_steps(&self, batch: &Batch) -> Result<Option<Steps<'_>>, Failure> {
        let config = &self.work.loaded.config;
        let Some(recipe) =
            batch
                .graph
                .common_recipe(&config.graph, &self.work.picked.targets, self.work.filter)
        else {
            return Ok(None);
        };
        // Distinct recipes keep their worker-local lock even if reuse leaves just one recipe.
        if self.interrupt.requested()
            || recipe
                .iter()
                .any(|name| fastgate_run::session::shared_paths(&config.steps[name]))
        {
            return Ok(None);
        }
        let Some(leaf) = batch
            .graph
            .nodes()
            .find(|id| batch.graph.state(id) == Some(State::Ready) && needs_steps(config, id))
        else {
            return Ok(None);
        };
        let staging = self
            .capture
            .begin_staging()
            .map_err(|e| fault(format!("cannot create shared staging folder: {e}")))?;
        let fresh = fastgate_run::verdict_cache::fresh_steps(
            config,
            &self.work.picked.targets,
            recipe,
            |name| batch.snapshots.contains_key(name),
        );
        Ok(Some(Steps {
            recipe,
            staging,
            leaf: leaf.clone(),
            fresh,
        }))
    }

    /// The threads the shared steps hold while they run: every thread when no ready leaf can run
    /// beside them, else half, rounded up, because every leaf that needs them waits for them.
    pub(super) fn steps_width(&self, batch: &Batch) -> u32 {
        let config = &self.work.loaded.config;
        let beside = batch
            .graph
            .nodes()
            .any(|id| batch.graph.state(id) == Some(State::Ready) && !needs_steps(config, id));
        if beside {
            batch.width.div_ceil(2)
        } else {
            batch.width
        }
    }

    /// Takes the slots of the shared steps, whose worker's run is `run`. They start before every
    /// target, so the slots are free.
    pub(super) fn fund_steps(
        &self,
        batch: &mut Batch,
        run: &str,
        width: u32,
    ) -> Result<(), Failure> {
        let steps = Suite {
            place: 0,
            slots: width,
            processes: 0,
            each: 0,
            passes: false,
        };
        match batch.suites.begin(run, steps).map_err(fault)? {
            true => Ok(()),
            false => Err(fault("the shared steps found the run's threads in use")),
        }
    }

    /// The sealed job of the worker that runs `steps` on `width` threads, whose logs go to the
    /// coordinator's folder in `logs`.
    pub(super) fn steps_job(
        &self,
        steps: &Steps<'_>,
        width: u32,
        (logs, batch): (LogDirectory, &super::Batch),
    ) -> Result<TargetJob, Failure> {
        let (LogDirectory::Invocation(identity) | LogDirectory::GraphJob(identity)) = logs;
        let (target, part) = steps.leaf.names();
        Ok(TargetJob {
            shared: Default::default(),
            prepared: None,
            selection: self.work.selection.to_vec(),
            databases: None,
            target: target.into(),
            part: part.map(str::to_owned),
            registration: self.lease.registration(),
            coordinator: crate::frame::worker::Coordinator::current(RunId::new(self.work.run_id)?)?,
            run: RunId::generate(),
            threads: width,
            build: None,
            builds: batch.builds.clone(),
            allowance: batch
                .allowance
                .ok_or_else(|| fault("the run's memory is not known yet"))?,
            logs: LogDirectory::Invocation(identity),
            sample: false,
            shared_metadata: None,
            before_handoff: None,
            coordinator_snapshot: None,
            coordinator_folders: None,
            started_at: None,
            steps: Some(SharedSteps {
                recipe: steps.recipe.to_vec(),
                staging: steps.staging.clone(),
                fresh: steps.fresh,
            }),
        })
    }

    /// Runs the shared steps in their worker, `job`, and stops at the first that fails. They stop,
    /// the one that runs included, as soon as the run stops its workers: on an interrupt, an abort
    /// or a fail-fast stop, because no leaf that needs them starts after that.
    pub(super) fn run_steps(&self, job: &TargetJob, watch: &Watch<'_>) -> Done {
        let Launched { exit, report, .. } = self.launch(job, None, watch)?;
        panic_for_test();
        let stopped = || {
            let steps = job.steps.as_ref().ok_or_else(|| fault("no shared steps"))?;
            let first = steps.recipe.first().map_or("", String::as_str);
            let stopped = Prepared::stopped(steps.staging.clone(), first);
            Ok((stopped, Vec::new(), reports::Said::default()))
        };
        match exit {
            Ok(ObservedExit::Exited(Some(exit))) => steps_report(job, report, exit),
            Ok(ObservedExit::Stopped) => stopped(),
            Ok(ObservedExit::Exited(None)) if self.stop_for(&job.run) => stopped(),
            Err(Failed::Refused(diag)) if diag.code.id == code::CANCELLED.id => stopped(),
            Err(error) => Err(capture_fault(error)),
            Ok(ObservedExit::Exited(None)) => Err(fault("the worker supplied no observed exit")),
        }
    }

    /// Asks Go once, in the coordinator, for the flags of every ready leaf that reuses no pass,
    /// and of the steps it needs, so its workers take the answers instead of asking again. Go reads
    /// its flags from its settings, not from files a step writes, so this need not wait for steps.
    pub(super) fn command_flags(&self, batch: &Batch) {
        let ready = || {
            batch
                .graph
                .nodes()
                .filter(|id| batch.graph.state(id) == Some(State::Ready))
        };
        if self.interrupt.requested() || ready().nth(1).is_none() {
            return;
        }
        let project = (self.work.loaded, self.home, self.work.project);
        let config = &self.work.loaded.config;
        crate::languages::of_project(project, None, |languages| {
            for id in ready().filter(|id| !batch.snapshots.contains_key(id.run_name())) {
                languages.prepare_command_flags(&self.work.loaded.root, config, id);
            }
        });
    }
}

/// What the shared steps' worker `job` reported in `report` when it exited with `exit`: the result
/// it left for the leaves, and each step's report.
fn steps_report(job: &TargetJob, report: std::fs::File, exit: i32) -> Done {
    let (packet, _) = emit::read_job_packet(report).map_err(output_fault)?;
    let staging = job.steps.as_ref().map(|steps| steps.staging.as_path());
    judged(packet, (job.run.as_str(), staging), exit)
}

/// The steps' result in `packet`, from the worker of run `run` that exited with `exit`. It must
/// name the staging folder the coordinator made, because every leaf that needs the steps takes its
/// files from there. A worker that exits other than 0 though no step failed met a fault of its
/// own, such as a tree not shown ended, so its files are not used and the run ends with its error.
fn judged(packet: JobPacket, (run, staging): (&str, Option<&Path>), exit: i32) -> Done {
    let doc = &packet.document;
    let ours = doc["run_id"] == run && doc["exit_code"] == exit;
    let prepared = packet.evidence.and_then(|evidence| evidence.prepared);
    let why = packet.diagnostics.trim();
    let Some(prepared) = prepared.filter(|prepared| ours && Some(prepared.staging()) == staging)
    else {
        return Err(fault(format!(
            "the shared steps' worker exited {exit} without their result: {why}"
        )));
    };
    if exit != 0 && prepared.failed.is_none() {
        return Err(fault(format!(
            "the shared steps' worker exited {exit} though no step failed: {why}"
        )));
    }
    let steps = doc["steps"].as_array().cloned().unwrap_or_default();
    let rows = doc["diagnostics"].as_array().cloned().unwrap_or_default();
    Ok((prepared, steps, unblocked(rows, packet.diagnostics)))
}

/// What the steps' worker said, without the error of a step that failed: each target that step
/// blocks says it already, with the same reason and log.
fn unblocked(rows: Vec<Value>, mut text: String) -> reports::Said {
    let failed = fastgate_diag::codes::run::STEP_FAILED.id;
    let (blocked, rows): (Vec<Value>, Vec<Value>) =
        rows.into_iter().partition(|row| row["code"] == failed);
    for rendered in blocked.iter().filter_map(|row| row["rendered"].as_str()) {
        text = text.replacen(rendered, "", 1);
    }
    reports::Said { rows, text }
}

/// Panics once the steps ran, in a test build's run that asks for it, so a test can prove that a
/// panic in the steps' supervisor still ends the run.
fn panic_for_test() {
    if std::env::var_os("FG_TEST_RUNTIME").is_some()
        && std::env::var_os("FG_TEST_PANIC_IN_STEPS").is_some()
    {
        panic!("the test asked the shared steps' supervisor to panic");
    }
}

#[cfg(test)]
mod tests {
    use super::{JobPacket, judged};
    use serde_json::json;
    use std::path::Path;

    /// The packet of a steps worker of run `run` that left its files in `staging` with every step
    /// passed, exited `exit` and said `why`.
    fn packet(staging: &str, exit: i32, why: &str) -> JobPacket {
        serde_json::from_value(json!({
            "document": {"run_id": "r1", "exit_code": exit, "steps": [{"name": "gen", "status": "passed"}]},
            "diagnostics": why,
            "evidence": {
                "reason": null,
                "filter_missed": false,
                "cases": [],
                "prepared": {"staging": staging, "serial": false, "passed": ["gen"], "failed": null},
            },
        }))
        .expect("a packet")
    }

    #[test]
    fn a_steps_worker_that_failed_with_every_step_passed_releases_no_files() {
        let why = "error[FG8010]: the run's slice did not stop";
        let Err(failure) = judged(packet("/s", 3, why), ("r1", Some(Path::new("/s"))), 3) else {
            panic!("a worker fault must not release the steps' files");
        };
        assert!(format!("{failure:?}").contains("FG8010"), "{failure:?}");
        let passed = judged(packet("/s", 0, ""), ("r1", Some(Path::new("/s"))), 0);
        assert!(
            passed.is_ok_and(|(prepared, steps, _)| prepared.failed.is_none() && steps.len() == 1)
        );
    }

    #[test]
    fn a_steps_result_that_names_another_staging_folder_is_refused() {
        let other = judged(
            packet("/elsewhere", 0, ""),
            ("r1", Some(Path::new("/s"))),
            0,
        );
        assert!(other.is_err());
    }
}
