//! Enroll and settle speculative files using the normal foreground file recipe and retired proof.

use super::{
    Source, proof,
    recipe::{self, Prepared},
};
use crate::commands::run::{
    ordinary_cache,
    pregate::{Job, MAX_COHORT, MAX_INVENTORY, fault},
};
use crate::frame::spec::Failure;
use fastgate_answer::{Memo, NoLease};
use fastgate_passes::{Checkout, Segments, Store};
use fastgate_reuse::{Attempt, Completed, Outcome, PassDetails, Verdict, Writer};
use fastgate_run::{
    CaseStatus,
    command::per_file,
    session::{Report, TargetReport},
};
use fastgate_tree::{Ask, Counts, Coverage, Label, Root, Shape};
use fastgate_walk::Enrolment;

pub(in crate::commands::run) fn speculative_files(
    source: &Source<'_, '_>,
    job: &Job,
    inventory: &[String],
    launch: impl FnOnce(Vec<String>) -> Result<Report, Failure>,
    publish: impl FnOnce(Writer<'_>) -> Result<(), Failure>,
) -> Result<(), Failure> {
    let files = affected(source, job, inventory)?;
    let Some((_, first)) = files.first() else {
        return Ok(());
    };
    let store = fastgate_reuse::open_store(source.home, source.work.project)?;
    let checkout = Checkout::of(first.roots.checkout()).map_err(|why| fault(why.to_string()))?;
    let mut writer = Writer::speculative(&store, &checkout);
    let mut memo = Memo::default();
    let begun = begin(&writer, &store, &job.target, files, &mut memo)?;
    let started = fastgate_queue::model::now_ms();
    let run = fastgate_queue::RunId::new(source.work.run_id)?;
    let origin = fastgate_status::insights::speculation::origin(&run);
    let report = launch(begun.iter().map(|entry| entry.file.clone()).collect())?;
    if let Some(target) = complete_target(&report, job, &begun) {
        let redactor = fastgate_run::session::run_redactor(&source.work.loaded.config, None);
        for entry in begun {
            let row = entry.finish(source, target, &redactor, (&origin, started), &mut memo);
            if let Ok(row) = row {
                writer.push(row)?;
            }
        }
        publish(writer)?;
    }
    Ok(())
}

fn affected(
    source: &Source<'_, '_>,
    job: &Job,
    inventory: &[String],
) -> Result<Vec<(String, Prepared)>, Failure> {
    let edits: Vec<Label> = job
        .edited
        .iter()
        .filter_map(|path| Label::new(Root::Checkout, path.as_bytes()).ok())
        .collect();
    // Large targets can still run directly edited operands without scanning every stored shape.
    let dependency_search = inventory.len() <= MAX_INVENTORY;
    let mut store = None;
    if dependency_search {
        store = fastgate_reuse::open_existing_store(source.home, source.work.project)?;
    }
    let segments = store.as_ref().map(Store::segments).transpose()?;
    let examined = if dependency_search {
        inventory
    } else {
        &job.files
    };
    let mut ranked = Vec::new();
    for file in examined {
        let Ok(recipe) = recipe::prepare_file(source, &job.target, file) else {
            continue;
        };
        let direct = job.files.binary_search(file).is_ok();
        if direct
            || store
                .as_ref()
                .zip(segments.as_ref())
                .is_some_and(|view| has_dependency(view, &job.target, &recipe, &edits))
        {
            ranked.push((!direct, file.clone(), recipe));
        }
    }
    ranked.sort_by_key(|entry| entry.0);
    let entries: Vec<_> = ranked
        .iter()
        .map(|(.., recipe)| (job.target.as_str(), recipe))
        .collect();
    let hits = super::super::validate_entries(source, &entries).ok();
    let missed = ranked
        .into_iter()
        .enumerate()
        .filter_map(|(index, (_, file, recipe))| {
            let hit = hits
                .as_ref()
                .and_then(|rows| rows.get(index))
                .is_some_and(|row| row.as_ref().is_ok_and(|credit| credit.single_pass()));
            (!hit).then_some((file, recipe))
        });
    Ok(missed.take(MAX_COHORT).collect())
}

fn has_dependency(
    (store, segments): (&Store, &Segments<'_>),
    target: &str,
    prepared: &Prepared,
    edits: &[Label],
) -> bool {
    store
        .weak_for_target(target, &prepared.recipe)
        .ok()
        .and_then(|weak| segments.candidates(&weak).ok())
        .into_iter()
        .flatten()
        .take(4)
        .filter_map(|digest| segments.shape(&digest))
        .any(|shape| asks_about_edit(&shape, edits))
}

fn asks_about_edit(shape: &Shape, edits: &[Label]) -> bool {
    edits.iter().any(|edit| {
        if shape.find(edit).is_some() {
            return true;
        }
        let Some((_, parent)) = edit.names().split_last() else {
            return false;
        };
        Label::from_names(Root::Checkout, parent.to_vec())
            .ok()
            .and_then(|label| shape.find(&label))
            .is_some_and(|id| shape.ask(id).contains(Ask::LIST))
    })
}

struct Begun<'s> {
    file: String,
    recipe: Prepared,
    attempt: Attempt<'s>,
}

fn begin<'s>(
    writer: &Writer<'s>,
    store: &Store,
    target: &str,
    files: Vec<(String, Prepared)>,
    memo: &mut Memo,
) -> Result<Vec<Begun<'s>>, Failure> {
    files
        .into_iter()
        .map(|(file, recipe)| {
            let weak = store.weak_for_target(target, &recipe.recipe)?;
            let enrolment = Enrolment {
                launch: &recipe.launches,
                ..Enrolment::default()
            };
            let attempt = writer.begin(&weak, &recipe.roots, enrolment, memo, &NoLease)?;
            Ok(Begun {
                file,
                recipe,
                attempt,
            })
        })
        .collect()
}

fn complete_target<'a>(
    report: &'a Report,
    job: &Job,
    begun: &[Begun<'_>],
) -> Option<&'a TargetReport> {
    let [target] = report.targets.as_slice() else {
        return None;
    };
    (report.exit() <= 1
        && report.steps.is_empty()
        && report.stopped.is_none()
        && target.name == job.target
        && target.cases.len() == begun.len()
        && begun.iter().all(|entry| {
            target
                .cases
                .iter()
                .filter(|row| row.result.id.0 == entry.file)
                .count()
                == 1
        }))
    .then_some(target)
}

impl<'s> Begun<'s> {
    fn finish(
        self,
        source: &Source<'_, '_>,
        target: &TargetReport,
        redactor: &fastgate_run::process::redact::Redactor,
        (origin, started): (&str, u64),
        memo: &mut Memo,
    ) -> Result<fastgate_reuse::Finished<'s>, Failure> {
        let run = source.work.run_id;
        let counts = counts(target, &self.file).map_err(fault)?;
        let lane = per_file::lane(&self.file);
        let mut evidence = target.observations.iter().filter(|observation| {
            let identity = observation.identity();
            identity.target == target.name && identity.run_id == run && identity.lane == lane
        });
        let Some(recording) = evidence.next().filter(|_| evidence.next().is_none()) else {
            return Err(fault("the file did not supply its exact retired recording"));
        };
        let logs = recording
            .questions()
            .map_err(|why| fault(ordinary_cache::observation_fault(why)))?;
        let file = source.work.loaded.root.join(&self.file);
        let fresh =
            proof::verified_walk_for(source.home, redactor, logs, &self.recipe, counts, &[file])
                .map_err(fault)?;
        let coverage = Coverage::new();
        let verdict = fresh.counts.map_or(Verdict::Failed, |counts| {
            Verdict::Passed(PassDetails {
                coverage: &coverage,
                counts,
                run: origin,
                started_ms: started,
                finished_ms: fastgate_queue::model::now_ms().max(started),
                version: None,
            })
        });
        Ok(self.attempt.prepare(
            Outcome::Completed(Completed {
                walk: fresh.walk.as_ref(),
                witness: &[],
                facts: &fresh.facts,
                allow_old_external: true,
                verdict,
            }),
            memo,
            &NoLease,
        )?)
    }
}

fn counts(target: &TargetReport, file: &str) -> Result<Option<Counts>, &'static str> {
    let case = target
        .cases
        .iter()
        .find(|row| row.result.id.0 == file)
        .ok_or("the file did not report a verdict")?;
    let retry_free = case.result.retries == Some(0)
        && !case.result.retry_count_unknown
        && case.result.earlier.is_empty();
    match (target.exit(), case.status, retry_free) {
        (0 | 1, CaseStatus::Passed, true) => Ok(Some(Counts {
            passed: 1,
            ..Counts::default()
        })),
        (1, CaseStatus::Failed, _) => Ok(None),
        _ => Err("the file did not prove a complete retry-free verdict"),
    }
}

#[cfg(test)]
mod tests;
