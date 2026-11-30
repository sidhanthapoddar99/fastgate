//! The existing first-use order and selected readers of one shared staging directory.

mod capture;
pub(super) mod proof;
mod provider;

use super::{Driver, Failure, Leaf, Prepared, Work, fault, output_fault};
use crate::frame::emit::{JOB_REPORT_LIMIT, JobPacket};
use crate::frame::worker::StagingJob;
use fast_gate_config::PrepareOutput;
use fast_gate_config::{Config, JobId, RunKind};
use fast_gate_diag::{Diagnostic, codes::queue as code};
use fast_gate_queue::history::MeasuredRun;
use fast_gate_queue::jobs::lifecycle::Verdict;
use fast_gate_queue::jobs::output::{
    GenerationId, JobOutputs, OutputCap, OutputManifest, ReaderRoom,
};
use fast_gate_queue::model::{Registration, RunId};
use fast_gate_queue::{Ended, Request, store::OutputWriter};
use fast_gate_run::session::{PrepareMode, graph::Graph};
use provider::Provider;
use serde_json::Value;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::io::{Read, Seek};
use std::path::PathBuf;
use std::time::SystemTime;

pub(super) fn plan_digest(work: &Work<'_>, parent: &str, selected: &[String]) -> Option<String> {
    let config = &work.loaded.config;
    let output = config.runs[parent].prepare_output.as_ref()?;
    let steps: Vec<_> = selected
        .iter()
        .map(|name| {
            let step = &config.steps[name];
            let paths: Vec<_> = step
                .inputs
                .iter()
                .chain(&step.outputs)
                .map(|p| &p.glob)
                .collect();
            (name, &step.argv, &step.wrap, &step.env, step.timeout, paths)
        })
        .collect();
    super::digest(
        work,
        &(
            1u8,
            &output.root,
            output.bytes,
            &output.producer_private,
            &output.producer_private_files,
            steps,
        ),
    )
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Plan {
    pub(super) steps: Vec<String>,
    pub(super) readers: BTreeSet<JobId>,
}

impl Plan {
    pub(super) fn select<H: Eq>(work: &Work<'_>, graph: &Graph<H>) -> Option<Self> {
        Self::from_selection(&work.loaded.config, &work.picked.targets, graph.nodes())
    }

    fn from_selection<'a>(
        config: &Config,
        targets: &[String],
        nodes: impl Iterator<Item = &'a JobId>,
    ) -> Option<Self> {
        let selected: BTreeSet<_> = nodes
            .filter(|id| !matches!(id, JobId::Step(_) | JobId::Prepare))
            .collect();
        let mut plan = Self {
            steps: Vec::new(),
            readers: BTreeSet::new(),
        };
        let mut seen = BTreeSet::new();
        for parent in targets {
            let run = &config.runs[parent];
            match &run.kind {
                RunKind::Parts(parts) => {
                    for name in parts {
                        let id = JobId::Part {
                            parent: parent.clone(),
                            name: name.clone(),
                        };
                        if selected.contains(&id) {
                            let needs = run.needs.iter().chain(&config.runs[name].needs);
                            insert(&mut plan, &mut seen, id, needs);
                        }
                    }
                }
                _ => {
                    let id = JobId::Target(parent.clone());
                    if selected.contains(&id) {
                        insert(&mut plan, &mut seen, id, run.needs.iter());
                    }
                }
            }
        }
        (!plan.steps.is_empty()).then_some(plan)
    }
}

fn insert<'a>(
    plan: &mut Plan,
    seen: &mut BTreeSet<&'a str>,
    id: JobId,
    needs: impl Iterator<Item = &'a String>,
) {
    let mut first = needs.peekable();
    if first.peek().is_some() {
        plan.readers.insert(id);
    }
    plan.steps
        .extend(first.filter(|step| seen.insert(step)).cloned());
}

pub(super) struct Candidate<'a> {
    pub target: &'a str,
    pub plan: Plan,
    pub output: &'a PrepareOutput,
}

impl<'a> Candidate<'a> {
    pub fn new(config: &'a Config, plan: Plan) -> Result<Self, String> {
        let mut contract = None;
        for reader in &plan.readers {
            let name = match reader {
                JobId::Target(name) | JobId::Part { parent: name, .. } => name,
                _ => unreachable!("only test leaves read a prepare output"),
            };
            let (target, run) = config.runs.get_key_value(name).expect("a selected target");
            let output = run.prepare_output.as_ref().ok_or_else(|| {
                format!(
                    "serial execution preserves the shared preparation for {}; target `{target}` has no prepare-output contract",
                    plan.steps.join(", ")
                )
            })?;
            if let Some((first, expected)) = contract {
                if output != expected {
                    return Err(format!(
                        "serial execution preserves the different prepare-output contracts for `{first}` and `{target}`"
                    ));
                }
            } else {
                contract = Some((target.as_str(), output));
            }
        }
        let (target, output) = contract.expect("preparation has a selected reader");
        Ok(Self {
            target,
            plan,
            output,
        })
    }
}

pub(super) struct Group {
    pub target: String,
    generation: GenerationId,
    plan: Plan,
    readers: BTreeSet<RunId>,
    output: PrepareOutput,
    mode: PrepareMode,
    phase: Phase,
}

enum Phase {
    Waiting,
    Published(Box<Provider>),
}

#[derive(Clone)]
pub(super) struct WriterPlan {
    pub generation: GenerationId,
    steps: Vec<String>,
    readers: BTreeSet<RunId>,
    root: PathBuf,
    mode: PrepareMode,
}

pub(super) struct Published {
    provider: Box<Provider>,
    pub steps: Vec<Value>,
}

pub(super) enum Publication {
    Verified(Box<Published>),
    MountChanged(PathBuf),
}

enum VerifySteps {
    Complete(Vec<Value>, SystemTime),
    MountChanged(PathBuf),
}

impl Group {
    pub fn awaits_publication(&self) -> bool {
        matches!(self.phase, Phase::Waiting)
    }

    pub fn new(
        invocation: &Registration,
        candidate: Candidate<'_>,
        mode: PrepareMode,
        ids: &BTreeMap<JobId, RunId>,
    ) -> Self {
        let Candidate {
            target,
            plan,
            output,
        } = candidate;
        Self {
            target: target.into(),
            generation: GenerationId::planned(invocation.clone(), ids[&JobId::Prepare].clone()),
            readers: plan.readers.iter().map(|id| ids[id].clone()).collect(),
            plan,
            output: output.clone(),
            mode,
            phase: Phase::Waiting,
        }
    }

    pub fn assignment(&self, id: &JobId) -> Option<Box<StagingJob>> {
        let assignment = if *id == JobId::Prepare {
            StagingJob::Produce {
                generation: self.generation.clone(),
                steps: self.plan.steps.clone(),
                root: self.output.root.clone(),
                private: self.output.producer_private.clone(),
                private_files: self.output.producer_private_files.clone(),
                mode: self.mode,
            }
        } else if self.plan.readers.contains(id) {
            StagingJob::Read {
                generation: self.generation.clone(),
                completed: self.plan.steps.iter().cloned().collect(),
            }
        } else {
            return None;
        };
        Some(Box::new(assignment))
    }

    pub fn declare(
        &self,
        driver: &Driver<'_, '_>,
        plans: &mut BTreeMap<JobId, (Request, Prepared)>,
    ) -> Result<(), Failure> {
        let reads = self.plan.readers.iter().map(|id| &plans[id].0.ask);
        let reader = ReaderRoom::for_asks(reads).map_err(fault)?;
        let (request, prepared) = &plans[&JobId::Prepare];
        let cold = self.output.bytes;
        let (bytes, provider_ram) = match self.mode {
            PrepareMode::Run => prepared.history.as_ref(),
            PrepareMode::Audit => None,
        }
        .map_or((cold, cold.get()), |history| history.output_budgets(cold));
        let id = driver.ledger.declare_output(
            driver.invocation,
            OutputManifest {
                producer: request.run.clone(),
                consumers: self.readers.clone(),
                logical_root: self.output.root.clone(),
                cap: OutputCap::Disk {
                    bytes,
                    backing: driver.queue.store.root().to_path_buf(),
                },
                reader,
                provider_ram,
            },
        )?;
        if id != self.generation {
            return Err(fault("the queue declared a different output generation"));
        }
        Ok(())
    }

    pub fn uses(&self, id: &JobId) -> JobOutputs<'_> {
        JobOutputs {
            produces: (*id == JobId::Prepare).then_some(&self.generation),
            reads: if self.plan.readers.contains(id) {
                std::slice::from_ref(&self.generation)
            } else {
                &[]
            },
        }
    }

    pub fn writer(&self, id: &JobId) -> Option<WriterPlan> {
        (*id == JobId::Prepare).then(|| WriterPlan {
            generation: self.generation.clone(),
            steps: self.plan.steps.clone(),
            readers: self.readers.clone(),
            root: self.output.root.clone(),
            mode: self.mode,
        })
    }

    pub fn published(&mut self, published: Published) -> Result<Vec<Value>, Failure> {
        if !matches!(self.phase, Phase::Waiting) {
            return Err(fault("the generated view was already published"));
        }
        self.phase = Phase::Published(published.provider);
        Ok(published.steps)
    }

    pub fn reader_granted(&mut self, registration: &Registration) -> Result<(), Failure> {
        if self.readers.contains(&registration.run) {
            self.provider()?.start_reader(registration.clone())?;
        }
        Ok(())
    }

    pub fn reader_retired(&mut self, registration: &Registration) -> Result<(), Failure> {
        if self.readers.contains(&registration.run) {
            self.provider()?.reader_retired(registration)?;
        }
        Ok(())
    }

    pub fn reader_not_run(&mut self, run: &RunId) -> Result<(), Failure> {
        if self.readers.contains(run) {
            self.provider()?.reader_did_not_start(run)?;
        }
        Ok(())
    }

    fn provider(&mut self) -> Result<&mut Provider, Failure> {
        match &mut self.phase {
            Phase::Published(provider) => Ok(provider),
            Phase::Waiting => Err(fault("the reader has no verified generated view")),
        }
    }

    pub fn retire(
        mut self,
        driver: &Driver<'_, '_>,
        blocked: impl IntoIterator<Item = RunId>,
    ) -> Result<(), Failure> {
        // Drain can prove the blocked jobs never ran while still reporting live output backing.
        let _ = driver.ledger.drain_invocation(driver.invocation);
        if matches!(self.phase, Phase::Published(_)) {
            for run in blocked {
                if self.readers.contains(&run) {
                    let job = driver.ledger.job(&run, driver.invocation)?;
                    if !matches!(job.result(), Some(Verdict::NotRun(_))) {
                        return Err(fault("a blocked reader could not prove non-start"));
                    }
                    self.reader_not_run(&run)?;
                }
            }
        }
        if let Phase::Published(provider) = self.phase {
            provider.retire()?;
        }
        driver.ledger.retire_output(&self.generation)?;
        Ok(())
    }
}

impl WriterPlan {
    pub fn publish(
        self,
        leaf: Leaf,
        output: OutputWriter,
        registration: &Registration,
        driver: &Driver<'_, '_>,
    ) -> Result<Publication, Failure> {
        let audit = super::audit_command(driver.work);
        let (steps, started) = match self.steps(&leaf, Some(&audit)) {
            Ok(VerifySteps::Complete(steps, started)) => (steps, started),
            Ok(VerifySteps::MountChanged(log)) => {
                leaf.retired.finish(Verdict::Unjudged(
                    "the prepare mount tree changed while it was watched".into(),
                ))?;
                return Ok(Publication::MountChanged(log));
            }
            Err(failure) => {
                leaf.retired.finish(Verdict::Unjudged(
                    "the prepare worker did not prove a pass".into(),
                ))?;
                if let Some(history) = &leaf.history {
                    history.invalidate()?;
                }
                return Err(failure);
            }
        };
        let measured = MeasuredRun::exited(leaf.retired.finished());
        let publication = Provider::publish(
            leaf.retired,
            output,
            registration,
            driver.work.project,
            self.readers,
            &self.root,
            started,
        );
        let (provider, output) = match publication {
            Ok(result) => result,
            Err(failure) => {
                if let Some(history) = &leaf.history {
                    history.invalidate()?;
                }
                return Err(failure);
            }
        };
        if let (Some(history), Some(measured)) = (leaf.history, measured) {
            let _ = history.record_pass(measured, Some(output));
        }
        Ok(Publication::Verified(Box::new(Published {
            provider: Box::new(provider),
            steps,
        })))
    }

    pub(super) fn audit(&self, leaf: Leaf, output: &OutputWriter) -> Result<Vec<Value>, Failure> {
        let checked = self.steps(&leaf, None).and_then(|proof| match proof {
            VerifySteps::Complete(steps, started) => {
                let backing = leaf.retired.output_provider_root(output)?;
                capture::Capture::generated(
                    output.path(),
                    &self.root,
                    backing.snapshot_limit(),
                    started,
                )
                .map_err(|why| fault(format!("the audited output could not be captured: {why}")))?;
                Ok(steps)
            }
            VerifySteps::MountChanged(log) => Err(Diagnostic::error(
                &code::COMMAND_NOT_RUN,
                "the prepare mount tree changed while it was watched",
            )
            .note(format!("See the step log at {}", log.display()))
            .into()),
        });
        let reported = if checked.is_ok() {
            Verdict::Pass
        } else {
            Verdict::Unjudged("the prepare audit did not verify the mount boundary".into())
        };
        leaf.retired.finish(reported)?;
        checked
    }

    fn steps(&self, leaf: &Leaf, audit: Option<&str>) -> Result<VerifySteps, Failure> {
        let finish = leaf.retired.finished();
        let worker = match &finish.ended {
            Ended::Exited(status) => format!("the prepare worker ended with {status}"),
            Ended::Retired(reason) => {
                return Err(fault(format!(
                    "the queue stopped the prepare producer. {reason}"
                )));
            }
            Ended::NotRun(reason) => {
                return Err(fault(format!("the prepare worker did not run. {reason}")));
            }
            Ended::Cancelled(Some(status)) => {
                return Err(fault(format!(
                    "the prepare worker was cancelled and ended with {status}"
                )));
            }
            Ended::Cancelled(None) => {
                return Err(fault("the prepare worker was cancelled before starting"));
            }
        };
        if finish.left != 0 {
            return Err(fault(format!(
                "{worker}. The producer did not retire cleanly. {} processes were left.",
                finish.left
            )));
        }
        let expected_command = match self.mode {
            PrepareMode::Run => "run",
            PrepareMode::Audit => "audit",
        };
        let mut file = leaf.report.try_clone().map_err(output_fault)?;
        file.rewind().map_err(output_fault)?;
        let mut bytes = Vec::new();
        file.take((JOB_REPORT_LIMIT + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(output_fault)?;
        if bytes.len() > JOB_REPORT_LIMIT {
            return Err(fault("the prepare report exceeded its memory limit"));
        }
        let packet: JobPacket = serde_json::from_slice(&bytes)
            .map_err(|_| fault(format!("{worker}. The worker did not return its report.")))?;
        let doc = packet.document;
        if doc["command"] != expected_command {
            return Err(fault(format!(
                "{worker}. The worker reported a different command."
            )));
        }
        if doc["run_id"] != leaf.run.as_str() {
            // Worker refusal before the step report, including a nonempty assigned root.
            let detail = (doc["exit_code"] == 3)
                .then(|| doc["diagnostics"][0]["cause"].as_str())
                .flatten();
            return Err(fault(detail.map_or_else(
                || worker.clone(),
                |detail| format!("{worker}. {detail}"),
            )));
        }
        let steps = doc["steps"]
            .as_array()
            .cloned()
            .ok_or_else(|| fault(format!("{worker}. The prepare step report is missing.")))?;
        if matches!(finish.ended, Ended::Exited(status) if status.code() == Some(3))
            && doc["exit_code"] == 3
            && let Some(log) = steps.last().and_then(|row| {
                (row["passed"] == false && row["mount_changed"] == true)
                    .then(|| row["log"].as_str())
                    .flatten()
            })
        {
            return Ok(VerifySteps::MountChanged(log.into()));
        }
        if !matches!(finish.ended, Ended::Exited(status) if status.success())
            || doc["ok"] != true
            || doc["exit_code"] != 0
            || !doc["targets"].as_array().is_some_and(Vec::is_empty)
        {
            let reason = doc["prepare_failure"].as_str().unwrap_or(&worker);
            let mut diagnostic = Diagnostic::error(&code::COMMAND_NOT_RUN, reason);
            if let Some(audit) = audit {
                diagnostic = diagnostic.note(format!(
                    "A denied write is one possible cause. Run `{audit}` to name the path."
                ));
            }
            if let Some(log) = steps
                .iter()
                .find(|row| row["passed"] == false)
                .and_then(|row| row["log"].as_str())
            {
                diagnostic = diagnostic.note(format!("See the step log at {log}"));
            }
            return Err(diagnostic.into());
        }
        if steps.len() != self.steps.len()
            || steps
                .iter()
                .zip(&self.steps)
                .any(|(row, name)| row["name"] != *name || row["passed"] != true)
        {
            return Err(fault(
                "the producer did not prove its exact prepare selection",
            ));
        }
        let started =
            serde_json::from_value(doc["producer_started"].clone()).map_err(output_fault)?;
        Ok(VerifySteps::Complete(steps, started))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fast_gate_config::{Find, LoadOptions};
    use fast_gate_run::CaseId;
    use fast_gate_run::contract::Filter;

    #[test]
    fn keeps_prepare_order_and_declares_only_the_selected_readers() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("fast-gate.toml"),
            r#"
[target.bundle]
runner = 'parts'
parts = ['second', 'first']
needs = ['shared']
[target.first]
runner = 'command'
selection = 'opt-in'
command = ['true']
needs = ['shared', 'a']
[target.second]
runner = 'command'
selection = 'opt-in'
command = ['true']
needs = ['b']
[step.shared]
command = ['true']
[step.a]
command = ['true']
[step.b]
command = ['true']
"#,
        )
        .unwrap();
        let config =
            fast_gate_config::load(&LoadOptions::files_only(Find::Upward(dir.path().into())))
                .unwrap()
                .config;
        let targets = ["bundle".to_owned()];
        let whole = Graph::<()>::select(&config.graph, &targets, None, true).unwrap();
        let plan = Plan::from_selection(&config, &targets, whole.nodes()).unwrap();
        assert_eq!(plan.steps, ["shared", "b", "a"]);
        assert_eq!(plan.readers.len(), 2);

        let filter = Filter::Case(CaseId("first::first".into()));
        let one = Graph::<()>::select(&config.graph, &targets, Some(&filter), true).unwrap();
        let plan = Plan::from_selection(&config, &targets, one.nodes()).unwrap();
        assert_eq!(plan.steps, ["shared", "a"]);
        assert_eq!(
            plan.readers.into_iter().collect::<Vec<_>>(),
            [JobId::Part {
                parent: "bundle".into(),
                name: "first".into()
            }]
        );
    }
}
