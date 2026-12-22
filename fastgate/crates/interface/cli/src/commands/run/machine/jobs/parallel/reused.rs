//! A ready hit settles without a worker unless a peer needs the same recipe.
//! Those consumers wait for their steps, then check their passes in their
//! workers. A target drawn for a verification sample always runs fresh.

use super::super::super::again;
use super::super::{Failure, Home, Work, fault, reports};
use super::{Batch, Driver, Settled};
use crate::commands::run::machine::look::reused_run;
use crate::commands::run::{Stands, leaf_evidence, reuse};
use crate::frame::events::seen::{Ended, Seen};
use crate::frame::worker::Look;
use fastgate_base::RunId;
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_run::language::Languages;
use fastgate_run::session::graph::State;
use fastgate_run::session::{self, TargetReport};
use fastgate_run::verdict_cache::{self, Notes, preparation::NO_LOOK};
use fastgate_workspace::config::{Config, JobId};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

/// Parts and workers that prepare their inputs take a fresh look.
pub(super) fn accepts_handoff(config: &Config, id: &JobId) -> bool {
    matches!(id, JobId::Target(name) if config.runs[name].needs.is_empty())
}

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
            let id = JobId::Target(name.clone());
            let (_, result) = self.reused_result(batch, dir, &id, target, &note)?;
            batch.results.insert(id, result);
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
            // query can fail. A snapshot replaces this row, with its reason if it fails.
            for id in batch.graph.nodes() {
                if batch.graph.state(id) == Some(State::Ready)
                    && super::prepare::needs_steps(planned, id)
                    && verdicts
                        .as_ref()
                        .is_none_or(|v| v.requires_preparation(id.run_name()))
                {
                    batch
                        .baseline
                        .insert(id.run_name().to_owned(), Err(NO_LOOK.into()));
                }
            }
            match verdicts {
                Some(mut verdicts) if looks_only => {
                    verdicts.capture_preparation();
                    let (asked, _) = self.leaves(batch, planned, languages, &verdicts);
                    if !asked.is_empty() {
                        let look = Look::begins();
                        let snapshots = verdicts.starting_parts(asked);
                        batch.starts.extend(look.starts(snapshots, &mut verdicts));
                        verdicts.add_preparation(&mut batch.baseline);
                    }
                    Ok(())
                }
                Some(verdicts) => self.settle_decided(batch, dir, (planned, languages, verdicts)),
                None => Ok(()),
            }
        };
        self.work
            .deciding(home, dir, args, Some(self.lease), decide)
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
        held: Option<&fastgate_queue::Lease>,
        decide: impl FnOnce(Option<verdict_cache::Run<'_>>, &Config, &Languages<'_>) -> T,
    ) -> T {
        let running = held
            .filter(|_| !self.loaded.project.resource.is_empty())
            .map(|lease| crate::languages::Running {
                shared: None,
                lease,
                fresh: false,
                only_go_source: false,
                funding: None,
                databases: None,
            });
        crate::languages::of_project((self.loaded, home, self.project), running, |languages| {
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
            let verdicts = keyed.verdicts(args);
            let verdicts = match self.answers_always {
                true => verdicts.map(|run| run.with_always(verdict_cache::Always::Answers)),
                false => verdicts,
            };
            decide(verdicts, &keyed.planned.config, languages)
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
        verdicts.capture_preparation();
        let (asked, multiple) = self.leaves(batch, planned, languages, &verdicts);
        if asked.is_empty() {
            return Ok(());
        }
        if let Some(answered) = self.work.answered {
            verdicts.sample(&answered.sampled);
        }
        verdicts.draw_test_samples();
        let mut recipients = BTreeSet::new();
        for (name, ..) in &asked {
            let id = JobId::Target(name.clone());
            if !multiple.contains(name)
                && batch.graph.state(&id) == Some(State::Ready)
                && accepts_handoff(planned, &id)
            {
                recipients.insert(name.clone());
            }
        }
        // Recording parses Cargo replies and stamps their manifests. Start
        // before the first lookup only if a worker can use the reply.
        if !recipients.is_empty() {
            verdicts.record_shared_metadata();
        }
        let look = Look::begins();
        let decided = verdicts.decide_leaves(asked, &multiple);
        batch.sampled = decided.sampled;
        let starts = look.starts(decided.snapshots, &mut verdicts);
        batch.starts.extend(starts);
        verdicts.add_preparation(&mut batch.baseline);
        let reports = self.ready_reports(planned, dir, &mut verdicts, decided.reused);
        for (id, _) in &reports {
            recipients.remove(id.run_name());
        }
        batch.handoff = Handoff::export(dir, &verdicts, &recipients);
        let notes = verdicts.keep_reused();
        for (id, report) in reports {
            self.settle(batch, dir, id, report, &notes)?;
        }
        Ok(())
    }

    /// Hold every hit whose recipe has any miss, including an unavailable
    /// log. Only its worker can accept it against the post-step tree.
    fn ready_reports(
        &self,
        config: &Config,
        dir: &Folder,
        verdicts: &mut verdict_cache::Run<'_>,
        mut hits: BTreeMap<String, verdict_cache::Reused>,
    ) -> Vec<(JobId, TargetReport)> {
        let mut pending = BTreeSet::new();
        let mut reports = Vec::new();
        let leaves = self
            .work
            .picked
            .targets
            .iter()
            .flat_map(|name| config.graph.leaves(name).unwrap_or_default());
        for leaf in leaves {
            let name = leaf.id.run_name();
            if let Some((pass, skipped)) = hits.remove(name) {
                if let Some(report) = session::reused_report(dir, name, pass, skipped) {
                    reports.push((leaf, report));
                    continue;
                }
                verdicts.forget(name);
            }
            if !leaf.prepares.is_empty() {
                pending.insert(&leaf.prepares);
            }
        }
        reports
            .into_iter()
            .filter_map(|(leaf, report)| {
                if pending.contains(&leaf.prepares) {
                    verdicts.forget(leaf.id.run_name());
                    None
                } else {
                    Some((leaf.id.clone(), report))
                }
            })
            .collect()
    }

    /// A pass is stored by name. Two selected parents can give the same
    /// part different steps, so leave those parts to the workers.
    fn leaves(
        &self,
        batch: &Batch,
        config: &Config,
        languages: &Languages<'_>,
        verdicts: &verdict_cache::Run<'_>,
    ) -> (Vec<verdict_cache::Asked>, BTreeSet<String>) {
        let mut ready = BTreeMap::new();
        let mut multiple = BTreeSet::new();
        for id in batch
            .graph
            .nodes()
            .filter(|id| batch.graph.state(id) == Some(State::Ready))
        {
            let (name, above) = match id {
                JobId::Target(name) => (name, &[][..]),
                JobId::Part { name, parent } => (name, config.runs[parent].needs.as_slice()),
            };
            // The recipe still needs a baseline even when the store cannot
            // identify this part uniquely. Match check_steps' prepared parent.
            if ready.contains_key(name) {
                multiple.insert(name.clone());
                if !super::prepare::needs_steps(config, id) {
                    continue;
                }
            }
            ready.insert(name.clone(), above.to_vec());
        }
        let lease = (&self.lease.env()[..], Stands::Inside);
        let place = (config, languages);
        let asked = self.work.asked(ready.into_iter(), lease, place, verdicts);
        (asked, multiple)
    }
}

impl Work<'_> {
    /// Each of `leaves` of the planned `config` that may reuse a pass, as its worker would key it.
    pub(in crate::commands::run::machine) fn asked(
        &self,
        leaves: impl Iterator<Item = again::Leaf>,
        lease: (&[(String, String)], Stands),
        (config, languages): (&Config, &Languages<'_>),
        verdicts: &verdict_cache::Run<'_>,
    ) -> Vec<verdict_cache::Asked> {
        if self.filter.is_some() {
            return Vec::new();
        }
        let place = (self.loaded.root.as_path(), config, languages);
        let may = |(name, _): &again::Leaf| {
            let run = config.runs.get(name);
            run.is_some_and(|run| session::may_reuse(name, run, verdicts))
        };
        let leaves = leaves.filter(may);
        leaves
            .filter_map(|leaf| again::keyed_leaf(leaf, lease, place))
            .collect()
    }
}

impl Driver<'_, '_> {
    /// Settles `target`, which reused a verified pass, as its worker's report would have.
    fn settle(
        &self,
        batch: &mut Batch,
        dir: &Folder,
        id: JobId,
        report: TargetReport,
        notes: &Notes,
    ) -> Result<(), Failure> {
        let target = id.names().0.to_owned();
        let (run, result) = self.reused_result(batch, dir, &id, report, notes)?;
        let settled = batch.graph.reuse(&id);
        settled.map_err(|_| fault("the reused target was not ready"))?;
        batch.results.insert(id, result);
        let status = Ended::Passed;
        self.publish(&run, Seen::End { target, status });
        Ok(())
    }

    pub(super) fn publish_retired(&self, batch: &mut Batch, dir: &Folder) {
        let Some(args) = self.work.reuse else { return };
        let runs = &self.work.loaded.config.runs;
        let pending: Vec<_> = batch
            .results
            .iter_mut()
            .filter_map(|(id, result)| {
                let Settled::Judged(packet) = result else {
                    return None;
                };
                let proof = packet.worker.evidence.as_mut()?.deferred.take()?;
                if packet.exit != 0 {
                    return None;
                }
                let above = id.names().1.and(runs.get(id.names().0));
                let above = above.map_or_else(Vec::new, |parent| parent.needs.clone());
                Some(((id.run_name().to_owned(), above), proof))
            })
            .collect();
        if pending.is_empty()
            || batch.interrupted
            || super::super::super::cap_clear(self.lease).is_err()
        {
            return;
        }
        let lease = (&self.lease.env()[..], Stands::Inside);
        self.work.deciding(
            self.home,
            dir,
            args,
            Some(self.lease),
            |verdicts, config, languages| {
                let Some(verdicts) = verdicts else {
                    return;
                };
                let place = (self.work.loaded.root.as_path(), config, languages);
                let jobs = pending
                    .into_iter()
                    .filter_map(|(leaf, proof)| {
                        Some((again::keyed_leaf(leaf, lease, place)?, proof))
                    })
                    .collect();
                verdicts.publish_retired(jobs);
            },
        );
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
        let leaf = |id: &JobId| {
            let above = id.names().1.and(runs.get(id.names().0));
            let above = above.map_or_else(Vec::new, |parent| parent.needs.clone());
            (id.run_name().to_owned(), above)
        };
        let leaves = ids.iter().map(leaf).collect();
        let moved = self.work.moved(self.home, dir, leaves, Some(self.lease));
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
        id: &JobId,
        target: TargetReport,
        notes: &Notes,
    ) -> Result<(RunId, Settled), Failure> {
        let run = RunId::generate();
        let (name, part) = id.names();
        let note = only(notes, id.run_name());
        let target = match part {
            Some(_) => session::reused_part(name, target),
            None => target,
        };
        let report = reused_run(vec![target]);
        let shown = (dir, run.as_str());
        let (outcome, row) = self.work.reused_outcome(self.home, shown, &report, &note);
        let mut outcome = leaf_evidence(outcome, part, &report, None, None);
        if let Some(row) = row {
            outcome = outcome.job_timings(row);
        }
        let printed = crate::frame::emit::job_result("run", Ok(outcome));
        let packet = reports::Packet::parse(&printed.stdout, (&run, name), printed.exit)?;
        let packet = super::super::exact_leaf(packet, part)?;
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

/// The files that the coordinator's look leaves in the run's own folder for its workers. They go
/// when this drops, whatever ends the run, because they hold keyed hashes of environments.
pub(super) struct Handoff {
    dir: PathBuf,
    /// What `cargo metadata` answered.
    pub(super) metadata: Option<verdict_cache::SealedFile>,
    /// The looks at the targets and at the checkout. They serve the first workers alone, because
    /// those may change a file.
    pub(super) looks: Option<verdict_cache::SealedFile>,
}

impl Handoff {
    /// What `verdicts` leaves in `dir` for the workers of `recipients`.
    fn export(
        dir: &Folder,
        verdicts: &verdict_cache::Run<'_>,
        recipients: &BTreeSet<String>,
    ) -> Option<Self> {
        if recipients.is_empty() {
            return None;
        }
        let mut files = Self {
            dir: dir.path().to_owned(),
            metadata: None,
            looks: None,
        };
        let shared = verdicts.shared_metadata();
        if !shared.is_empty() {
            files.metadata = write_shared_metadata(dir, &shared);
        }
        let looks = verdicts.before_handoff_for(|name| recipients.contains(name));
        files.looks = looks.and_then(|looks| write_before_handoff(dir, &looks));
        Some(files)
    }
}

impl Drop for Handoff {
    fn drop(&mut self) {
        for file in [&self.metadata, &self.looks].into_iter().flatten() {
            let _ = std::fs::remove_file(self.dir.join(&file.file));
        }
    }
}

/// Writes the coordinator's pre-run `cargo metadata` answers into the run's own invocation folder
/// and returns the sealed reference for `TargetJob`. Returns `None` on any I/O or serialization
/// failure so workers fall back to asking Cargo themselves.
fn write_shared_metadata(
    dir: &Folder,
    shared: &verdict_cache::SharedMetadata,
) -> Option<verdict_cache::SealedFile> {
    let _span = fastgate_base::trace::span("cache_export_metadata");
    const FILE: &str = ".shared-metadata.json";
    let mut writer =
        fastgate_base::bounded_io::BoundedWriter::new(verdict_cache::SharedMetadata::MAX_BYTES, 0);
    serde_json::to_writer(&mut writer, shared).ok()?;
    verdict_cache::SealedFile::write(dir, FILE, &writer.buf).ok()
}

fn write_before_handoff(
    dir: &Folder,
    handoff: &verdict_cache::BeforeHandoff,
) -> Option<verdict_cache::SealedFile> {
    let _span = fastgate_base::trace::span("cache_export_before");
    const FILE: &str = ".before-handoff.bin";
    let bytes = handoff.to_bytes()?;
    verdict_cache::SealedFile::write(dir, FILE, &bytes).ok()
}
