//! Recheck the entire shared recipe before any leaf takes its staged files.
//! Retry once in clean staging. A failed command is never retried.

use super::{Batch, Driver, Failure, State, TargetJob, fault, launch::Watch, prepare};
use crate::commands::run::Stands;
use crate::commands::run::machine::again;
use crate::frame::worker::{Look, SharedSteps, Starts};
use fastgate_base::RunId;
use fastgate_base::fs::claimed::Claimed;
use fastgate_cache::ordinary::{PreparationChange, PreparationOutcome};
use fastgate_run::session;
use fastgate_run::verdict_cache::built_beside::Builds;
use fastgate_run::verdict_cache::preparation::{self, Revisions};
use fastgate_run::verdict_cache::preparation_note;
use fastgate_run::verdict_cache::unsettled::Unsettled;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::Ordering;

pub(super) type Done = Result<(prepare::Completed, After), Failure>;

/// What the look after the shared recipes found of the leaves that need them. It is empty when there
/// was no such look, or it proves nothing.
#[derive(Default)]
pub(super) struct After {
    pub(super) revisions: Revisions,
    pub(super) starts: Starts,
    /// The leaves whose inputs moved while the steps ran.
    pub(super) unsettled: Unsettled,
    /// Whether the steps read what each leaf found after them, though something else may have
    /// moved meanwhile.
    still: bool,
}

pub(super) struct Check {
    before: Revisions,
    /// Where the build tools of the leaves beside the steps write.
    writes: Builds,
    parents: BTreeMap<String, Vec<String>>,
}

impl Driver<'_, '_> {
    pub(super) fn check_steps(&self, batch: &mut Batch) -> Check {
        let config = &self.work.loaded.config;
        let mut before = Revisions::new();
        let mut parents = BTreeMap::new();
        for id in batch.graph.nodes() {
            if batch.graph.state(id) != Some(State::Ready) || !prepare::needs_steps(config, id) {
                continue;
            }
            let (name, above) = again::leaf(config, id);
            if let Some(row) = batch.baseline.remove(&name) {
                before.insert(name.clone(), row);
            }
            parents.insert(name, above);
        }
        Check {
            before,
            writes: batch.writes.clone(),
            parents,
        }
    }

    fn after_steps(&self, check: &mut Check, dir: &Claimed) -> After {
        let Some(args) = self.work.reuse else {
            return After::default();
        };
        self.work.deciding(
            self.home,
            dir,
            args,
            Some(self.lease),
            |verdicts, config, languages| {
                let Some(mut verdicts) = verdicts else {
                    return After::default();
                };
                let leaves = check.parents.clone().into_iter();
                let lease = (&self.lease.env()[..], Stands::Inside);
                let place = (config, languages);
                let asked = self.work.asked(leaves, lease, place, &verdicts);
                verdicts.capture_preparation();
                let look = Look::begins();
                verdicts.look_after_steps(asked);
                let mut revisions = verdicts.take_preparation();
                // The steps owe no proof to a leaf that has no key now.
                (check.before).retain(|name, _| verdicts.requires_preparation(name));
                verdicts.look_beside(&mut revisions, &check.parents, &check.writes);
                // A leaf that the look refused a pass has a revision too, which its worker checks.
                let known = revisions.iter().filter_map(|(name, row)| {
                    let row = row.as_ref().ok()?;
                    Some((name.clone(), row.snapshot.clone()))
                });
                let starts = look.starts(known.collect(), &mut verdicts);
                let looks = (&check.before, &revisions);
                let (unsettled, still) = verdicts.unsettled(&check.parents, looks, &check.writes);
                After {
                    unsettled,
                    still,
                    revisions,
                    starts,
                }
            },
        )
    }

    pub(super) fn checked_steps(
        &self,
        (mut job, mut steps): (TargetJob, SharedSteps),
        watch: &Watch<'_>,
        dir: &Claimed,
        mut check: Check,
    ) -> Done {
        let mut first = self.run_steps(&job, &steps, watch)?;
        if first.0.failed.is_some() || check.parents.is_empty() || self.work.reuse.is_none() {
            return Ok((first, After::default()));
        }
        let after = self.after_steps(&mut check, dir);
        if after.still {
            return Ok((first, after));
        }
        let Some(note) = self.difference(&check.before, &after.revisions, &steps, false) else {
            return Ok((first, after));
        };
        if let Some(why) = watch.unretired.take() {
            return Err(fault(format!("the shared recipes did not retire: {why}")));
        }
        if note.outcome == PreparationOutcome::Unproven
            || watch.abort.load(Ordering::Acquire)
            || self.stop_for(&job.run)
        {
            first.0.seal.change = Some(note);
            return Ok((first, After::default()));
        }
        // The second attempt gives this run a pass to store. For some cases of its targets it costs
        // more than it saves, so those without one run alone.
        if self.work.filter.is_some() {
            return Ok((first, after));
        }
        check.before = after.revisions;
        job.run = RunId::generate();
        renew(&mut steps, &mut first.1, dir.path())?;
        let (mut prepared, reports, said) = self.run_steps(&job, &steps, watch)?;
        first.1.extend(reports);
        first.2.rows.extend(said.rows);
        first.2.text.push_str(&said.text);
        let mut last = After::default();
        if prepared.failed.is_none() {
            last = self.after_steps(&mut check, dir);
            prepared.seal.change = Some(
                self.difference(&check.before, &last.revisions, &steps, true)
                    .unwrap_or(note),
            );
        }
        Ok(((prepared, first.1, first.2), last))
    }

    fn difference(
        &self,
        before: &Revisions,
        after: &Revisions,
        steps: &SharedSteps,
        retry: bool,
    ) -> Option<PreparationChange> {
        use PreparationOutcome::*;
        let step = steps.recipe.first()?;
        let lacking = preparation::lacking(before, after);
        if lacking.is_empty() && before == after {
            return None;
        }
        let missing = !preparation::ready_after(before, after);
        let pairs = before.iter().filter_map(|(name, old)| {
            Some((
                old.as_ref().ok()?.paths.as_ref(),
                after.get(name)?.as_ref().ok()?.paths.as_ref(),
            ))
        });
        let (paths, removed) = fastgate_cache::declared::Preparation::changes(pairs);
        let outcome = if missing { Unproven } else { Retried };
        // A movement that the second attempt shows too needs its advice.
        let repo = retry.then(|| self.work.checkout.repo().ok()).flatten();
        let mask = session::run_redactor(&self.work.loaded.config, self.work.filter);
        let mut note = preparation_note::change(
            step,
            outcome,
            paths,
            removed,
            &mask,
            repo.map(|repo| (self.work.loaded, repo)),
        );
        if missing {
            preparation_note::unverified(&mut note, lacking, &mask);
        }
        Some(note)
    }
}

/// Keep both transcripts. Both staging directories retire with the capture.
fn renew(
    steps: &mut SharedSteps,
    reports: &mut [serde_json::Value],
    dir: &Path,
) -> Result<(), Failure> {
    let failed = |e| fault(format!("could not prepare a clean retry: {e}"));
    let fresh = steps.staging.with_file_name("stage-retry");
    std::fs::create_dir(&fresh).map_err(failed)?;
    steps.staging = fresh;
    for report in reports {
        let path = Path::new(
            report["log"]
                .as_str()
                .ok_or_else(|| fault("missing step log"))?,
        );
        if path.parent() != Some(dir) {
            return Err(fault("invalid step log"));
        }
        let first = path.with_extension("first.log");
        std::fs::rename(path, &first).map_err(failed)?;
        report["log"] = serde_json::json!(first);
    }
    Ok(())
}
