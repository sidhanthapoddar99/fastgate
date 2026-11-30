//! An exact, ordered prepare recipe and the readers of its output generation.

mod capture;
pub(super) mod proof;
mod provider;

use super::{Draft, Driver, Failure, Leaf, Work, fault, output_fault};
use crate::frame::emit::{JOB_REPORT_LIMIT, JobPacket};
use crate::frame::worker::StagingJob;
use fast_gate_config::PrepareOutput;
use fast_gate_config::{Config, JobId};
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
            2u8,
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

pub(super) struct Candidate<'a> {
    pub target: &'a str,
    pub plan: Plan,
    pub output: &'a PrepareOutput,
}

fn selected_leaves<'a, H: Eq>(
    config: &'a Config,
    graph: &'a Graph<H>,
) -> impl Iterator<Item = (&'a str, &'a fast_gate_config::build::graph::Leaf)> {
    graph.nodes().filter_map(|id| {
        let parent = match id {
            JobId::Target(parent) | JobId::Part { parent, .. } => parent,
            JobId::Step(_) | JobId::Prepare(_) => return None,
        };
        let leaf = config
            .graph
            .leaves(parent)
            .and_then(|leaves| leaves.iter().find(|leaf| leaf.id == *id))
            .expect("a selected leaf");
        (!leaf.prepares.is_empty()).then_some((parent.as_str(), leaf))
    })
}

pub(super) fn recipe_clash<H: Eq>(config: &Config, graph: &Graph<H>) -> Option<String> {
    let mut leaves = selected_leaves(config, graph).map(|(_, leaf)| leaf);
    let first = leaves.next()?;
    let different = leaves.find(|leaf| leaf.prepares != first.prepares)?;
    let name = |id: &JobId| match id {
        JobId::Target(target) => target.clone(),
        JobId::Part { parent, name } => format!("{parent}::{name}"),
        _ => unreachable!("a selected leaf"),
    };
    Some(format!(
        "`{}` needs [{}] and `{}` needs [{}]",
        name(&first.id),
        first.prepares.join(", "),
        name(&different.id),
        different.prepares.join(", "),
    ))
}

impl<'a> Candidate<'a> {
    pub fn select<H: Eq>(config: &'a Config, graph: &Graph<H>) -> Result<Vec<Self>, String> {
        let mut candidates: Vec<Self> = Vec::new();
        for (parent, leaf) in selected_leaves(config, graph) {
            let id = &leaf.id;
            let (target, run) = config
                .runs
                .get_key_value(parent)
                .expect("a selected target");
            let output = run.prepare_output.as_ref().ok_or_else(|| {
                format!(
                    "serial execution preserves the shared preparation for {}; target `{target}` has no prepare-output contract",
                    leaf.prepares.join(", ")
                )
            })?;
            if let Some(candidate) = candidates.iter_mut().find(|candidate| {
                candidate.output == output && candidate.plan.steps == leaf.prepares
            }) {
                candidate.plan.readers.insert(id.clone());
            } else {
                candidates.push(Self {
                    target,
                    plan: Plan {
                        steps: leaf.prepares.clone(),
                        readers: [id.clone()].into(),
                    },
                    output,
                });
            }
        }
        Ok(candidates)
    }
}

pub(super) struct Group {
    pub target: String,
    pub id: JobId,
    generation: GenerationId,
    plan: Plan,
    readers: BTreeSet<RunId>,
    output: PrepareOutput,
    mode: PrepareMode,
    phase: Phase,
}

fn part_capacity(
    producer: u64,
    reader: u64,
    provider: u64,
    stable: (u32, u64),
    why: &str,
) -> Diagnostic {
    use fast_gate_queue::bytes;
    Diagnostic::warning(
        &fast_gate_diag::codes::run::SERIAL_PARTS,
        format!(
            "using the per-part route: {why}. Shared staging needs {} for the producer, {} for the reader and {} for the provider. The stable budget is {} and {} threads. A single lease needs {} for the serial parts",
            bytes(producer),
            bytes(reader),
            bytes(provider),
            bytes(stable.1),
            stable.0,
            bytes(producer.max(reader))
        ),
    )
}

pub(super) enum Funding {
    Shared(OutputManifest),
    PerPart(Diagnostic),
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
        id: JobId,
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
            generation: GenerationId::planned(invocation.clone(), ids[&id].clone()),
            id,
            readers: plan.readers.iter().map(|id| ids[id].clone()).collect(),
            plan,
            output: output.clone(),
            mode,
            phase: Phase::Waiting,
        }
    }

    pub fn owns(&self, id: &JobId) -> bool {
        self.id == *id || self.plan.readers.contains(id)
    }

    pub fn assignment(&self, id: &JobId) -> Option<Box<StagingJob>> {
        let assignment = if *id == self.id {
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
                completed: self.plan.steps.clone(),
            }
        } else {
            return None;
        };
        Some(Box::new(assignment))
    }

    pub fn funding(
        &self,
        driver: &Driver<'_, '_>,
        drafts: &BTreeMap<JobId, (Request, Draft)>,
    ) -> Result<Funding, Failure> {
        let (request, producer) = &drafts[&self.id];
        let cap = self.output.bytes;
        let (bytes, provider_ram) = match self.mode {
            PrepareMode::Run => producer.history.as_ref(),
            PrepareMode::Audit => None,
        }
        .map_or((cap, cap.get()), |history| history.output_budgets(cap));
        let (threads, memory) = driver.queue.stable_capacity(request)?;
        let readers = || self.plan.readers.iter().map(|id| &drafts[id].0.ask);
        let fallback = |why: &str| {
            let reader = readers().map(|ask| ask.memory).max().unwrap_or_default();
            Funding::PerPart(part_capacity(
                request.ask.memory,
                reader,
                provider_ram,
                (threads, memory),
                why,
            ))
        };
        let reader = match ReaderRoom::for_asks(readers()) {
            Ok(reader) => reader,
            Err(why) => return Ok(fallback(why)),
        };
        let manifest = OutputManifest {
            producer: request.run.clone(),
            consumers: self.readers.clone(),
            logical_root: self.output.root.clone(),
            cap: OutputCap::Disk {
                bytes,
                backing: driver.queue.store.root().to_path_buf(),
            },
            reader,
            provider_ram,
        };
        let mut funded = request.ask.clone();
        match manifest.fund_producer(&mut funded) {
            Err(why) => Ok(fallback(why)),
            Ok(()) if funded.memory > memory || funded.threads_min > threads => {
                Ok(fallback("the combined request exceeds the stable budget"))
            }
            Ok(()) => Ok(Funding::Shared(manifest)),
        }
    }

    pub fn declare(
        &self,
        driver: &Driver<'_, '_>,
        manifest: OutputManifest,
    ) -> Result<(), Failure> {
        let id = driver.ledger.declare_output(driver.invocation, manifest)?;
        if id != self.generation {
            return Err(fault("the queue declared a different output generation"));
        }
        Ok(())
    }

    pub fn uses(&self, id: &JobId) -> JobOutputs<'_> {
        JobOutputs {
            produces: (*id == self.id).then_some(&self.generation),
            reads: if self.plan.readers.contains(id) {
                std::slice::from_ref(&self.generation)
            } else {
                &[]
            },
        }
    }

    pub fn writer(&self, id: &JobId) -> Option<WriterPlan> {
        (*id == self.id).then(|| WriterPlan {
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
prepare-output = { root = 'generated', bytes = 4194304 }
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
        let candidates = Candidate::select(&config, &whole).unwrap();
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[0].plan.steps, ["shared", "b"]);
        assert_eq!(candidates[1].plan.steps, ["shared", "a"]);
        assert_eq!(candidates[0].plan.readers.len(), 1);
        assert_eq!(candidates[1].plan.readers.len(), 1);

        let filter = Filter::Case(CaseId("first::first".into()));
        let one = Graph::<()>::select(&config.graph, &targets, Some(&filter), true).unwrap();
        let mut candidates = Candidate::select(&config, &one).unwrap();
        assert_eq!(candidates.len(), 1);
        let plan = candidates.remove(0).plan;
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
