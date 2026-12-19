//! A ready hit settles without a worker unless a peer needs the same recipe.
//! Those consumers wait for their steps, then check their passes in their
//! workers. A target drawn for a verification sample always runs fresh.

use super::super::super::again;
use super::super::{Failure, Home, Work, fault, reports};
use super::{Batch, Driver, Settled};
use crate::commands::run::machine::look::reused_run;
use crate::commands::run::{leaf_evidence, reuse};
use crate::frame::events::seen::{Ended, Seen};
use fastgate_base::RunId;
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_run::language::Languages;
use fastgate_run::session::graph::State;
use fastgate_run::session::{self, TargetReport};
use fastgate_run::verdict_cache::{self, Notes};
use fastgate_workspace::config::{Config, JobId, RunKind};
use std::collections::{BTreeMap, BTreeSet};

type Asked = Vec<(String, BTreeMap<String, String>)>;

impl Settled {
    pub(super) fn reused(&self) -> bool {
        matches!(self, Self::Judged(packet)
            if crate::runview::reused::is(&packet.worker.document["targets"][0]))
    }
}

impl Driver<'_, '_> {
    /// Settles each target the run's starter found a verified pass for, then each ready one that
    /// reuses one now. It records each snapshotted target's starting digest, and marks each one
    /// drawn for a verification sample. A run in shadow mode reuses nothing, so the coordinator
    /// only records starting digests and lets workers decide.
    pub(super) fn settle_reused(&self, batch: &mut Batch, dir: &Folder) -> Result<(), Failure> {
        let _span = fastgate_base::trace::span("coordinator_reuse");
        let Some(args) = self.work.reuse else {
            return Ok(());
        };
        for name in self.work.answered.iter().flat_map(|a| a.passes.keys()) {
            let answered = self.work.answered.expect("it names the target");
            let (target, note) = super::super::super::look::settled(answered, name, dir)?;
            let (_, result) = self.reused_result(batch, dir, target, &note)?;
            batch.results.insert(JobId::Target(name.clone()), result);
        }
        if self.interrupt.requested() {
            return Ok(());
        }
        let (home, looks_only) = (self.home, reuse::looks_only(args));
        type Verdicts<'a> = verdict_cache::Run<'a>;
        let decide = |verdicts: Option<Verdicts<'_>>,
                      planned: &Config,
                      languages: &Languages<'_>| {
            // Seed one missing row per cacheable consumer before any Git
            // query can fail. A successful snapshot replaces this row.
            for id in batch.graph.nodes() {
                if batch.graph.state(id) == Some(State::Ready)
                    && super::prepare::needs_steps(planned, id)
                    && verdicts
                        .as_ref()
                        .is_none_or(|v| v.requires_preparation(id.run_name()))
                {
                    batch.baseline.insert(id.run_name().to_owned(), None);
                }
            }
            match verdicts {
                Some(mut verdicts) if looks_only => {
                    verdicts.capture_preparation();
                    self.snapshot_parts(batch, planned, languages, &mut verdicts, false);
                    batch.baseline.extend(verdicts.take_preparation());
                    let asked = self.asked(batch, planned, languages, &verdicts);
                    if !asked.is_empty() {
                        batch.snapshots.extend(verdicts.snapshots(&asked));
                        batch.baseline.extend(verdicts.take_preparation());
                    }
                    Ok(())
                }
                Some(verdicts) => self.settle_decided(batch, dir, (planned, languages, verdicts)),
                None => Ok(()),
            }
        };
        self.work.deciding(home, dir, args, decide)
    }
}

impl Work<'_> {
    /// Runs `decide` with the run's reuse decisions, or `None` where none can be made, over the
    /// run's config with its Cargo plan.
    pub(in crate::commands::run::machine) fn deciding<T>(
        &self,
        home: &Home,
        dir: &Folder,
        args: &clap::ArgMatches,
        decide: impl FnOnce(Option<verdict_cache::Run<'_>>, &Config, &Languages<'_>) -> T,
    ) -> T {
        crate::languages::of_project((self.loaded, home, self.project), None, |languages| {
            let at = reuse::At {
                home,
                project: self.project,
                run_id: self.run_id,
                dir,
                checkout: self.checkout,
            };
            let keyed = reuse::Keyed::new(
                self.loaded,
                self.selection,
                &self.picked.rust_scopes,
                languages,
                at,
            );
            decide(keyed.verdicts(args), &keyed.planned.config, languages)
        })
    }
}

impl Driver<'_, '_> {
    /// Decides every ready target `verdicts` may reuse, then settles each that reuses its pass.
    /// `planned` is the run's config with its Cargo plan, which `verdicts` keys passes by.
    fn settle_decided(
        &self,
        batch: &mut Batch,
        dir: &Folder,
        (planned, languages, mut verdicts): (&Config, &Languages<'_>, verdict_cache::Run<'_>),
    ) -> Result<(), Failure> {
        // Before any tool is asked, because an answer cached before this is never recorded, and
        // then every worker asks Cargo again.
        verdicts.record_shared_metadata();
        verdicts.capture_preparation();
        self.snapshot_parts(batch, planned, languages, &mut verdicts, true);
        batch.baseline.extend(verdicts.take_preparation());
        let asked = self.asked(batch, planned, languages, &verdicts);
        if asked.is_empty() {
            return Ok(());
        }
        if let Some(answered) = self.work.answered {
            verdicts.sample(&answered.sampled);
        }
        verdicts.draw_test_samples();
        let decided = verdicts.decide_all(&asked);
        let shared = verdicts.shared_metadata();
        batch.sampled = decided.sampled;
        batch.snapshots.extend(decided.snapshots);
        batch.baseline.extend(verdicts.take_preparation());
        batch.provisional.extend(decided.reused.keys().cloned());
        let reports = self.ready_reports(planned, dir, &mut verdicts, decided.reused);
        if !shared.is_empty() && reports.len() < asked.len() {
            batch.shared_metadata = write_shared_metadata(dir, &shared);
        }
        if reports.len() < asked.len()
            && let Some(handoff) = verdicts.before_handoff()
        {
            batch.before_handoff = write_before_handoff(dir, &handoff);
        }
        let notes = verdicts.keep_reused();
        for report in reports {
            self.settle(batch, dir, report, &notes)?;
        }
        Ok(())
    }

    /// An earlier hit waits if a miss or a part still needs its shared recipe.
    /// Its worker will recheck it before any report or note can claim a pass.
    fn ready_reports(
        &self,
        config: &Config,
        dir: &Folder,
        verdicts: &mut verdict_cache::Run<'_>,
        hits: BTreeMap<String, verdict_cache::Reused>,
    ) -> Vec<TargetReport> {
        if hits.is_empty() {
            return Vec::new();
        }
        let mut pending = self.pending_recipes(config, &hits);
        let initial = pending.len();
        let recipe = |name: &str| {
            config
                .graph
                .leaves(name)
                .and_then(|leaves| leaves.first())
                .map(|leaf| leaf.prepares.as_slice())
                .unwrap_or_default()
        };
        let mut reports = Vec::new();
        for (name, (pass, skipped)) in hits {
            let steps = recipe(&name);
            if pending.contains(steps) {
                verdicts.forget(&name);
            } else if let Some(report) = session::reused_report(dir, &name, pass, skipped) {
                reports.push(report);
            } else {
                // A missing log also sends its target back to a worker.
                verdicts.forget(&name);
                if !steps.is_empty() {
                    pending.insert(steps);
                }
            }
        }
        if pending.len() == initial {
            return reports;
        }
        reports.retain(|report| {
            if pending.contains(recipe(&report.name)) {
                verdicts.forget(&report.name);
                return false;
            }
            true
        });
        reports
    }

    fn pending_recipes<'a>(
        &self,
        config: &'a Config,
        hits: &BTreeMap<String, verdict_cache::Reused>,
    ) -> BTreeSet<&'a [String]> {
        self.work
            .picked
            .targets
            .iter()
            .filter(|target| !hits.contains_key(*target))
            .flat_map(|target| config.graph.leaves(target).unwrap_or_default())
            .map(|leaf| leaf.prepares.as_slice())
            .filter(|recipe| !recipe.is_empty())
            .collect()
    }

    // Parts decide reuse in the worker. Capture their input state before a common
    // step or a shared Cargo build can run, including the parent steps the worker keys.
    fn snapshot_parts(
        &self,
        batch: &mut Batch,
        config: &Config,
        languages: &Languages<'_>,
        verdicts: &mut verdict_cache::Run<'_>,
        probe: bool,
    ) {
        let mut parents = BTreeMap::new();
        for id in batch.graph.nodes() {
            if let JobId::Part { parent, name } = id
                && batch.graph.state(id) == Some(State::Ready)
                && (!config.runs[parent].needs.is_empty()
                    || !config.runs[name].needs.is_empty()
                    || matches!(&config.runs[name].kind, RunKind::Rust(test) if test.build.group.is_some()))
            {
                parents.insert(name, &config.runs[parent].needs);
            }
        }
        if parents.is_empty() {
            return;
        }
        let asked = self.work.asked(
            parents.keys().copied(),
            &self.lease.env(),
            (config, languages),
            verdicts,
        );
        if !asked.is_empty() {
            let parts = asked
                .into_iter()
                .map(|(name, env)| {
                    let above = parents[&name].clone();
                    (name, env, above)
                })
                .collect();
            if probe
                && batch
                    .graph
                    .common_recipe(&config.graph, &self.work.picked.targets, self.work.filter)
                    .is_some()
            {
                let decided = verdicts.probe_parts(parts);
                batch.provisional.extend(decided.reused.into_keys());
                batch.snapshots.extend(decided.snapshots);
            } else {
                batch.snapshots.extend(verdicts.part_snapshots(parts));
            }
        }
    }

    /// Each ready target of the planned `config` that may reuse a pass.
    fn asked(
        &self,
        batch: &Batch,
        config: &Config,
        languages: &Languages<'_>,
        verdicts: &verdict_cache::Run<'_>,
    ) -> Asked {
        let ready = batch
            .graph
            .nodes()
            .filter(|id| batch.graph.state(id) == Some(State::Ready));
        let names = ready.filter_map(|id| match id {
            JobId::Target(name) => Some(name),
            _ => None,
        });
        let plan = (config, languages);
        self.work.asked(names, &self.lease.env(), plan, verdicts)
    }
}

impl Work<'_> {
    /// Each target among `names` of the planned `config` that may reuse a pass, with
    /// the environment its worker would key it by: the lease's variables and the target's own over
    /// fastgate's.
    pub(in crate::commands::run::machine) fn asked<'n>(
        &self,
        names: impl Iterator<Item = &'n String>,
        lease: &[(String, String)],
        (config, languages): (&Config, &Languages<'_>),
        verdicts: &verdict_cache::Run<'_>,
    ) -> Asked {
        if self.filter.is_some() {
            return Vec::new();
        }
        names
            .filter_map(|name| {
                let run = config.runs.get(name)?;
                if !session::may_reuse(name, run, verdicts) {
                    return None;
                }
                let mut environment: BTreeMap<_, _> = lease.iter().cloned().collect();
                environment.extend(run.env.clone());
                let root = &self.loaded.root;
                let env =
                    session::keyed_environment(config, languages, root, (name, run), environment)?;
                Some((name.clone(), env))
            })
            .collect()
    }
}

impl Driver<'_, '_> {
    /// Settles `target`, which reused a verified pass, as its worker's report would have.
    fn settle(
        &self,
        batch: &mut Batch,
        dir: &Folder,
        report: TargetReport,
        notes: &Notes,
    ) -> Result<(), Failure> {
        let target = report.name.clone();
        let id = JobId::Target(target.clone());
        let (run, result) = self.reused_result(batch, dir, report, notes)?;
        let settled = batch.graph.reuse(&id);
        settled.map_err(|_| fault("the reused target was not ready"))?;
        batch.results.insert(id, result);
        let status = Ended::Passed;
        self.publish(&run, Seen::End { target, status });
        Ok(())
    }

    /// Takes back each reused pass whose target's files a worker of the run changed.
    pub(super) fn take_back_moved(&self, batch: &mut Batch, dir: &Folder) {
        if batch.spans.is_empty() || batch.interrupted {
            return;
        }
        let ids: Vec<JobId> = (batch.results.iter())
            .filter(|(_, result)| result.reused())
            .map(|(id, _)| id.clone())
            .collect();
        let runs = &self.work.loaded.config.runs;
        // Each worker keyed its actual share. The coordinator's budget for
        // all targets together would make a stable sibling look changed.
        let mut by_width = BTreeMap::<u64, Vec<again::Leaf>>::new();
        for id in &ids {
            let Settled::Judged(packet) = &batch.results[id] else {
                continue;
            };
            let width = packet.worker.document["width"].as_u64().unwrap_or_default();
            let above = id.names().1.and(runs.get(id.names().0));
            let above = above.map_or_else(Vec::new, |parent| parent.needs.clone());
            by_width
                .entry(width)
                .or_default()
                .push((id.run_name().to_owned(), above));
        }
        let mut moved = BTreeMap::new();
        for (width, leaves) in by_width {
            let mut env = self.lease.env();
            if width != 0 {
                for (name, value) in &mut env {
                    if name == fastgate_base::env::THREADS_ENV
                        || fastgate_base::env::TOOL_WIDTH_ENV_NAMES.contains(&name.as_str())
                    {
                        *value = width.to_string();
                    }
                }
            }
            moved.extend(self.work.moved(self.home, dir, leaves, &env));
        }
        for id in ids {
            if let Some(moved) = moved.get(id.run_name()) {
                let why = Failure(vec![again::refusal(id.run_name(), moved)]);
                batch.results.insert(id, Settled::Unjudged(why));
            }
        }
    }

    /// The result and run ID of the worker that would have reported `target` as reused: the run's
    /// own warnings, the target's cache note and its history row, checked as a worker's report is.
    fn reused_result(
        &self,
        batch: &mut Batch,
        dir: &Folder,
        target: TargetReport,
        notes: &Notes,
    ) -> Result<(RunId, Settled), Failure> {
        let (run, name) = (RunId::generate(), target.name.clone());
        let (report, note) = (reused_run(vec![target]), only(notes, &name));
        let shown = (dir, run.as_str());
        let (outcome, row) = self.work.reused_outcome(self.home, shown, &report, &note);
        let mut outcome = leaf_evidence(outcome, None, &report, None);
        if let Some(row) = row {
            outcome = outcome.job_timings(row);
        }
        let printed = crate::frame::emit::job_result("run", Ok(outcome));
        let packet = reports::Packet::parse(&printed.stdout, (&run, &name), printed.exit)?;
        let packet = super::super::exact_leaf(packet, None)?;
        match batch.retain_report(Settled::Judged(Box::new(packet))) {
            Settled::Unjudged(failure) => Err(failure),
            kept => Ok((run, kept)),
        }
    }
}

/// The note `notes` keeps for `name` alone, as the run of that one target would show it.
fn only(notes: &Notes, name: &str) -> Notes {
    let kept = notes.get_key_value(name);
    kept.map(|(name, note)| (name.clone(), note.clone()))
        .into_iter()
        .collect()
}

/// Writes the coordinator's pre-run `cargo metadata` answers into the run's own invocation folder
/// and returns the sealed reference for `TargetJob`. Returns `None` on any I/O or serialization
/// failure so workers fall back to asking Cargo themselves.
fn write_shared_metadata(
    dir: &Folder,
    shared: &verdict_cache::SharedMetadata,
) -> Option<crate::frame::worker::SharedMetadataRef> {
    const FILE: &str = ".shared-metadata.json";
    let mut writer =
        fastgate_base::bounded_io::BoundedWriter::new(verdict_cache::SharedMetadata::MAX_BYTES, 0);
    serde_json::to_writer(&mut writer, shared).ok()?;
    write_sealed(dir, FILE, &writer.buf)
}

fn write_before_handoff(
    dir: &Folder,
    handoff: &verdict_cache::BeforeHandoff,
) -> Option<crate::frame::worker::SharedMetadataRef> {
    const FILE: &str = ".before-handoff.bin";
    let bytes = handoff.to_bytes()?;
    write_sealed(dir, FILE, &bytes)
}

fn write_sealed(
    dir: &Folder,
    file: &str,
    bytes: &[u8],
) -> Option<crate::frame::worker::SharedMetadataRef> {
    use sha2::{Digest, Sha256};
    fastgate_base::fs::atomic::write_unflushed(&dir.path().join(file), bytes).ok()?;
    let sha256 = fastgate_base::hex::encode(Sha256::digest(bytes));
    Some(crate::frame::worker::SharedMetadataRef {
        file: file.to_owned(),
        sha256,
    })
}
