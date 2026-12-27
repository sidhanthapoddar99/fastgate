//! A ready target that reuses its pass settles without a worker. One drawn for a verification
//! sample always runs fresh.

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
use fastgate_run::verdict_cache::{self, Notes};
use fastgate_workspace::config::{Config, JobId};
use std::collections::{BTreeMap, BTreeSet};

/// Parts and workers that prepare their inputs take a fresh look.
pub(super) fn accepts_handoff(config: &Config, id: &JobId) -> bool {
    matches!(id, JobId::Target(name) if !config.has_prerequisites(name))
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
    /// drawn for a verification sample.
    pub(super) fn settle_reused(&self, batch: &mut Batch, dir: &Folder) -> Result<(), Failure> {
        let _span = fastgate_base::trace::span("coordinator_reuse");
        if self.work.reuse.is_none() {
            return Ok(());
        }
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
        self.look_for_passes(batch, dir)
    }

    /// Settles each ready target that reuses a pass now, of those that do not wait for a recipe.
    pub(super) fn look_for_passes(&self, batch: &mut Batch, dir: &Folder) -> Result<(), Failure> {
        let Some(args) = self.work.reuse else {
            return Ok(());
        };
        let (home, looks_only) = (self.home, reuse::looks_only(args));
        let placement = Some(super::super::super::placement(&batch.builds));
        type Verdicts<'a> = verdict_cache::Run<'a>;
        let decide = |verdicts: Option<Verdicts<'_>>,
                      planned: &Config,
                      languages: &Languages<'_>| {
            // Bound again, so they may borrow what lives no longer than this look.
            let mut verdicts = verdicts;
            if let Some(verdicts) = &mut verdicts {
                verdicts.tells_tools(Box::new(|why| self.publish(None, Seen::Tool { why })));
            }
            match verdicts {
                Some(mut verdicts) if looks_only => {
                    let asked = self.leaves(batch, planned, languages, &verdicts);
                    if !asked.is_empty() {
                        let look = Look::begins();
                        let snapshots = verdicts.starting_looks(&asked);
                        batch.starts.extend(look.starts(snapshots, &mut verdicts));
                    }
                    Ok(())
                }
                Some(verdicts) => self.settle_decided(batch, dir, (planned, languages, verdicts)),
                None => Ok(()),
            }
        };
        self.work
            .deciding_placed(home, dir, args, Some(self.lease), placement, decide)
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
        self.deciding_placed(home, dir, args, held, None, decide)
    }

    /// [`Self::deciding`] with a settled Rust build-folder `placement`, when known.
    pub(in crate::commands::run::machine) fn deciding_placed<T>(
        &self,
        home: &Home,
        dir: &Folder,
        args: &clap::ArgMatches,
        held: Option<&fastgate_queue::Lease>,
        placement: Option<fastgate_run::placement::Placement>,
        decide: impl FnOnce(Option<verdict_cache::Run<'_>>, &Config, &Languages<'_>) -> T,
    ) -> T {
        let running = held
            .filter(|_| {
                let recipes = &self.loaded.config.recipes;
                !self.loaded.project.resource.is_empty() || !recipes.blocks.is_empty()
            })
            .map(|lease| crate::languages::Running {
                shared: None,
                lease,
                fresh: false,
                only_go_source: false,
                funding: None,
                teller: None,
            });
        crate::languages::of_project_placed(
            (self.loaded, home, self.project),
            running,
            placement,
            |languages| {
                let keyed = self.keyed((home, dir), self.selection, languages);
                let verdicts = keyed.verdicts(args);
                let verdicts = match self.answers_always {
                    true => verdicts.map(|run| run.with_always(verdict_cache::Always::Answers)),
                    false => verdicts,
                };
                decide(verdicts, &keyed.planned.config, languages)
            },
        )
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
        let asked = self.leaves(batch, planned, languages, &verdicts);
        if asked.is_empty() {
            return Ok(());
        }
        // What was known before a recipe ran says nothing now, and its workers look for themselves.
        let first = !batch.recipes.looks_later();
        if let Some(answered) = self.work.answered.filter(|_| first) {
            verdicts.goes_on_from(answered);
        }
        verdicts.draw_test_samples();
        let mut recipients = BTreeSet::new();
        for (name, _) in asked.iter().filter(|_| first) {
            let id = JobId::Target(name.clone());
            if batch.graph.state(&id) == Some(State::Ready) && accepts_handoff(planned, &id) {
                recipients.insert(name.clone());
            }
        }
        // Recording parses Cargo replies and stamps their manifests. Start
        // before the first lookup only if a worker can use the reply.
        if !recipients.is_empty() {
            verdicts.record_shared_metadata();
        }
        let look = Look::begins();
        let decided = verdicts.decide_leaves(&asked);
        batch.sampled.extend(decided.sampled);
        let starts = look.starts(decided.snapshots, &mut verdicts);
        batch.starts.extend(starts);
        let reports = self.ready_reports(planned, dir, &mut verdicts, decided.reused);
        for (id, _) in &reports {
            recipients.remove(id.run_name());
        }
        if first {
            batch.handoff = Handoff::export(self.lease, &verdicts, &recipients);
        }
        batch.waited.learn(&verdicts.waited());
        let notes = verdicts.keep_reused();
        for (id, report) in reports {
            self.settle(batch, dir, id, report, &notes)?;
        }
        Ok(())
    }

    /// The report of each leaf that reuses a pass. One whose log cannot be written runs.
    fn ready_reports(
        &self,
        config: &Config,
        dir: &Folder,
        verdicts: &mut verdict_cache::Run<'_>,
        hits: BTreeMap<String, verdict_cache::Reused>,
    ) -> Vec<(JobId, TargetReport)> {
        let mut reports = Vec::new();
        let leaves = self
            .work
            .picked
            .targets
            .iter()
            .flat_map(|name| config.graph.leaves(name).unwrap_or_default());
        for leaf in leaves {
            let name = leaf.id.run_name();
            // Two selected parents can run one part, and the pass answers for both.
            let Some((pass, skipped)) = hits.get(name).cloned() else {
                continue;
            };
            match session::reused_report(dir, name, pass, skipped) {
                Some(report) => reports.push((leaf.id.clone(), report)),
                None => verdicts.forget(name),
            }
        }
        reports
    }

    /// The ready leaves to look up, each once, because the store has one pass by name.
    fn leaves(
        &self,
        batch: &Batch,
        config: &Config,
        languages: &Languages<'_>,
        verdicts: &verdict_cache::Run<'_>,
    ) -> Vec<verdict_cache::Asked> {
        let ready = batch
            .graph
            .nodes()
            .filter(|id| batch.graph.state(id) == Some(State::Ready) && batch.recipes.looks_at(id));
        let names: BTreeSet<&str> = ready.map(JobId::run_name).collect();
        let lease = (&self.lease.env()[..], Stands::Inside);
        let place = (config, languages);
        self.work.asked(names.into_iter(), lease, place, verdicts)
    }
}

impl Work<'_> {
    /// Each of `leaves` of the planned `config` that may reuse a pass, as its worker would key it.
    pub(in crate::commands::run::machine) fn asked<'n>(
        &self,
        leaves: impl Iterator<Item = &'n str>,
        lease: (&[(String, String)], Stands),
        (config, languages): (&Config, &Languages<'_>),
        verdicts: &verdict_cache::Run<'_>,
    ) -> Vec<verdict_cache::Asked> {
        let place = (self.loaded.root.as_path(), config, languages);
        let may = |name: &&str| {
            let run = config.runs.get(*name);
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
        self.publish(Some(&run), Seen::End { target, status });
        Ok(())
    }

    /// Only the outer process can see the end of a gate worker killed by the cap.
    pub(super) fn note_borrower(&self, batch: &Batch, id: &JobId, result: &Settled) {
        let Settled::Judged(packet) = result else {
            return;
        };
        let Some(proof) = packet.worker.leaf().and_then(|leaf| leaf.deferred.as_ref()) else {
            return;
        };
        if packet.exit == 0
            && batch.results.len() + 1 < batch.places.len()
            && super::super::super::is_gate(self.lease)
            && !self.interrupt.requested()
            && fastgate_diag::exit_code(&batch.warnings) == 0
            && let Some(copies) = batch.services.pending_copies(self.work.loaded, id)
            && super::super::super::cap_clear(self.lease).is_ok()
        {
            self.work
                .open_ends(self.home, self.lease)
                .waiting(copies, proof);
        }
    }

    pub(super) fn publish_retired(&self, batch: &mut Batch, dir: &Folder) {
        let Some(args) = self.work.reuse else { return };
        let pending: Vec<_> = batch
            .results
            .iter_mut()
            .filter_map(|(id, result)| {
                let Settled::Judged(packet) = result else {
                    return None;
                };
                let proof = packet.worker.evidence.as_mut()?.deferred.take()?;
                (packet.exit == 0).then(|| (id.run_name().to_owned(), proof))
            })
            .collect();
        if pending.is_empty() || super::super::super::cap_clear(self.lease).is_err() {
            return;
        }
        if batch.interrupted || self.interrupt.requested() {
            if let Ok(store) =
                fastgate_cache::ordinary::Results::open_verdict(self.home, self.work.project)
            {
                for (_, proof) in pending {
                    proof.returned(&store, &self.work.loaded.root);
                }
            }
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
                        Some((again::keyed_leaf(&leaf, lease, place)?, proof))
                    })
                    .collect();
                verdicts.publish_retired(jobs);
            },
        );
    }

    /// Takes back each reused pass whose target's files a worker or a recipe of the run changed, or
    /// that ended while the run waited for its grant.
    pub(super) fn take_back_moved(&self, batch: &mut Batch, dir: &Folder) {
        let ran = !batch.spans.is_empty() || batch.recipes.any();
        let idle = !ran && !self.work.waited_with_answers();
        if idle || batch.interrupted {
            return;
        }
        let reused = batch.results.iter().filter(|(_, result)| result.reused());
        let ids: Vec<JobId> = reused.map(|(id, _)| id.clone()).collect();
        let leaves = ids.iter().map(|id| id.run_name().to_owned()).collect();
        let held = (Some(self.lease), Stands::Inside);
        let placement = Some(super::super::super::placement(&batch.builds));
        let moved = self.work.moved(self.home, dir, leaves, held, placement);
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
        let mut outcome = leaf_evidence(outcome, part, &report, (None, None));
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

/// The files that the coordinator's look hands its workers. They go when this drops, whatever ends
/// the run.
pub(super) struct Handoff {
    /// What `cargo metadata` answered.
    pub(super) metadata: Option<verdict_cache::Handed>,
    /// The looks at the targets and at the checkout. They serve the first workers alone, because
    /// those may change a file.
    pub(super) looks: Option<verdict_cache::Handed>,
}

impl Handoff {
    /// What `verdicts` hands the workers of `recipients` under `lease`. On any failure a worker
    /// asks and looks for itself.
    fn export(
        lease: &fastgate_queue::Lease,
        verdicts: &verdict_cache::Run<'_>,
        recipients: &BTreeSet<String>,
    ) -> Option<Self> {
        if recipients.is_empty() {
            return None;
        }
        let shared = verdicts.shared_metadata();
        let looks = verdicts.before_handoff_for(|name| recipients.contains(name));
        Some(Self {
            metadata: (!shared.is_empty())
                .then(|| write_shared_metadata(lease, &shared))
                .flatten(),
            looks: looks.and_then(|looks| write_before_handoff(lease, &looks)),
        })
    }
}

fn write_shared_metadata(
    lease: &fastgate_queue::Lease,
    shared: &verdict_cache::SharedMetadata,
) -> Option<verdict_cache::Handed> {
    let _span = fastgate_base::trace::span("cache_export_metadata");
    let mut writer =
        fastgate_base::bounded_io::BoundedWriter::new(verdict_cache::SharedMetadata::MAX_BYTES, 0);
    serde_json::to_writer(&mut writer, shared).ok()?;
    verdict_cache::Handed::write(lease.hand_over().ok()?, &writer.buf).ok()
}

fn write_before_handoff(
    lease: &fastgate_queue::Lease,
    handoff: &verdict_cache::BeforeHandoff,
) -> Option<verdict_cache::Handed> {
    let _span = fastgate_base::trace::span("cache_export_before");
    verdict_cache::Handed::write(lease.hand_over().ok()?, &handoff.to_bytes()?).ok()
}
