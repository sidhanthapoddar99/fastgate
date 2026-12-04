//! Credit only recorded launches from the selected file inventory of the retired worker.

use super::super::files::Rechecked;
use super::{Begun, Driver, Outcome, Prepared, Session, Source, State, proof, recipe};
use crate::commands::run::{
    machine::jobs::{Failure, Recipe, reports::Packet},
    per_file::{Assignment, inventory},
};
use crate::frame::worker::FileTreeEvidence;
use crate::runview::cache::Decision;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_reuse::Disposition;
use fastgate_run::CaseStatus;
use fastgate_tree::Counts;
use std::collections::BTreeMap;

pub(super) struct BegunFiles<'s> {
    credited: Vec<String>,
    fresh: BTreeMap<String, Result<Begun<'s>, String>>,
    sampled: BTreeMap<String, crate::commands::worktree_cache::Sampled>,
}

impl<'s> Session<'s> {
    pub(super) fn begin_files(
        &self,
        driver: &Driver<'_, '_, '_>,
        source: &Source<'_, '_>,
        target: &str,
        assignment: &Assignment,
    ) -> Result<BegunFiles<'s>, String> {
        let plan = assignment.plan(inventory(driver.work.loaded, target)?)?;
        let sampled = plan.files.iter().enumerate().filter_map(|(index, file)| assignment.sampled(index).map(|sample| (file.clone(), sample))).collect();
        let fresh = plan
            .files
            .into_iter()
            .enumerate()
            .filter_map(|(index, file)| {
                if plan.credited.binary_search(&file).is_ok() {
                    return None;
                }
                let attempt = recipe::prepare_file(source, target, &file).and_then(|prepared| {
                    self.start(
                        driver,
                        target,
                        Prepared::Command(prepared),
                        assignment.sampled(index),
                    )
                });
                Some((file, attempt))
            })
            .collect();
        Ok(BegunFiles {
            credited: plan.credited,
            fresh,
            sampled,
        })
    }

    pub(in crate::commands::run::machine::jobs) fn settle_files(
        &self,
        driver: &Driver<'_, '_, '_>,
        target: &str,
        packet: &mut Packet,
        assignment: &Assignment,
        miss: &str,
    ) -> Result<(Decision, String, usize), Failure> {
        let mut state = self.state();
        let run = packet.worker.document["run_id"]
            .as_str()
            .unwrap_or_default();
        let mut begun = state
            .files
            .remove(run)
            .ok_or_else(|| stopped("the worker reported a different file attempt"))?
            .map_err(stopped)?;
        if let Some(evidence) = &packet.worker.evidence {
            let failed = begun.refuse_failed_samples(&evidence.file_failures);
            if driver.work.landing_reuse && !failed.is_empty() {
                if let Ok(Some(store)) = fastgate_reuse::open_existing_store(driver.home, driver.work.project) {
                    for sample in failed.into_iter().filter(|sample| sample.generation == store.generation()) {
                        if let Err(why) = store.quarantine(&fastgate_tree::Digest(sample.weak), "a sampled file failed") {
                            crate::frame::emit::write_diagnostic(&why);
                        }
                    }
                }
                state.cancel_file_attempts(begun);
                self.note_landing_disagreement();
                packet.mark_landing_disagreement("a hedged test file failed")?;
                return Ok((Decision::Unkeyable, "a hedged test file failed".into(), 0));
            }
        }
        let verified = match completed_selection(driver, target, assignment, &begun.credited) {
            Ok(verified) => verified,
            Err(why) => {
                state.cancel_file_attempts(begun);
                if packet.exit == 0 {
                    return Err(stopped(why));
                }
                return Ok((Decision::Unkeyable, why, 0));
            }
        };
        if packet.exit <= 1 {
            for origin in &verified.origins {
                fastgate_status::insights::speculation::notify_hit(
                    driver.home,
                    driver.work.project,
                    origin,
                );
            }
        }
        let rows = packet
            .worker
            .tree
            .take()
            .filter(|tree| {
                tree.identity.run_id == run
                    && tree.identity.target == target
                    && tree.identity.lane == "files"
            })
            .map(|tree| indexed(tree.files))
            .unwrap_or_default();
        if packet.exit == 0 && driver.work.landing_reuse {
            packet.worker.document["targets"][0]["case_reuse"] = serde_json::json!({
                "ran": begun.fresh.len(),
                "credited": begun.credited.len(),
                "hedged": begun.sampled.len(),
            });
        }
        let (decision, why) = state.finish_files(driver, packet.exit, begun, rows, miss);
        let cross_checkout_credits = if packet.exit <= 1 {
            verified.cross_checkout_credits
        } else {
            0
        };
        fastgate_status::insights::speculation::notify_cross_checkout(
            driver.home,
            driver.work.project,
            cross_checkout_credits,
        );
        Ok((decision, why, cross_checkout_credits))
    }
}

impl BegunFiles<'_> {
    fn refuse_failed_samples(&mut self, failed: &[String]) -> Vec<crate::commands::worktree_cache::Sampled> {
        for file in failed {
            let Some(entry @ Ok(_)) = self.fresh.get_mut(file) else {
                continue;
            };
            if !entry.as_ref().is_ok_and(|attempt| attempt.sample.is_some()) {
                continue;
            }
            let note = "a sampled file failed, so its cached pass was refused".to_owned();
            if let Ok(begun) = std::mem::replace(entry, Err(note))
                && let Err(why) = begun.attempt.refuse_retired_sample()
            {
                // Unresolved attempts also block reuse if the refusal could not be saved.
                *entry = Err(why.cause);
            }
        }
        failed.iter().filter_map(|file| self.sampled.get(file).copied()).collect()
    }
}

fn stopped(why: impl Into<String>) -> Failure {
    Diagnostic::error(&code::CANNOT_START, why.into()).into()
}

fn completed_selection(
    driver: &Driver<'_, '_, '_>,
    target: &str,
    assignment: &Assignment,
    credited: &[String],
) -> Result<Rechecked, String> {
    if !driver
        .work
        .matches
        .and_then(|args| crate::selection::load(args).ok())
        .is_some_and(|loaded| Recipe::new(&loaded, &driver.queue.limits) == driver.recipe)
    {
        return Err("the run settings changed during the file launches".into());
    }
    assignment.plan(inventory(driver.work.loaded, target)?)?;
    let source = Source::worker(driver.work, driver.home, driver.selection_memo);
    let checked = super::super::files::snapshot_for(&source, target, credited).map_err(|why| {
        format!("the reused file inputs or passes changed during the file launches: {why}")
    })?;
    if checked.snapshot != assignment.credit_snapshot {
        return Err("a reused file's inputs changed during the file launches".into());
    }
    assignment.plan(inventory(driver.work.loaded, target)?)?;
    Ok(checked)
}

fn indexed(rows: Vec<FileTreeEvidence>) -> BTreeMap<String, FileTreeEvidence> {
    let count = rows.len();
    let rows: BTreeMap<_, _> = rows
        .into_iter()
        .map(|row| (row.file.clone(), row))
        .collect();
    if rows.len() == count {
        rows
    } else {
        BTreeMap::new()
    }
}

impl<'s> State<'s> {
    fn finish_files(
        &mut self,
        driver: &Driver<'_, '_, '_>,
        exit: u8,
        begun: BegunFiles<'s>,
        mut rows: BTreeMap<String, FileTreeEvidence>,
        miss: &str,
    ) -> (Decision, String) {
        let reused = begun.credited.len();
        let ran = begun.fresh.len();
        let mut stored = 0;
        let mut judged = 0;
        let mut problem = None;
        for (file, attempt) in begun.fresh {
            let row = rows.remove(&file);
            if row
                .as_ref()
                .is_some_and(|row| matches!(row.status, CaseStatus::Passed | CaseStatus::Failed))
            {
                judged += 1;
            }
            let result =
                attempt.and_then(|attempt| self.finish_file(driver, exit, &file, attempt, row));
            match result {
                Ok(Disposition::Pass(_)) => stored += 1,
                Ok(Disposition::Refused(_)) => {}
                Ok(
                    Disposition::ShapeOnly(why)
                    | Disposition::Unkeyable(why)
                    | Disposition::Quarantined(why),
                )
                | Err(why) => {
                    problem.get_or_insert(why);
                }
                Ok(_) => {
                    problem.get_or_insert_with(|| "a file did not complete a tree attempt".into());
                }
            }
        }
        let mut note = format!(
            "{miss}. Reused {reused} files, judged {judged} of {ran} scheduled files, stored {stored} passes"
        );
        if let Some(problem) = problem {
            note.push_str(". ");
            note.push_str(&problem);
        }
        (Decision::Miss, note)
    }

    fn finish_file(
        &mut self,
        driver: &Driver<'_, '_, '_>,
        exit: u8,
        file: &str,
        attempt: Begun<'s>,
        row: Option<FileTreeEvidence>,
    ) -> Result<Disposition, String> {
        let fresh = row
            .as_ref()
            .ok_or("the worker did not judge this file".to_owned())
            .and_then(|row| file_walk(driver, exit, file, &attempt, row));
        match fresh {
            Ok(fresh) => self.finish_record(driver, attempt, fresh),
            Err(why) => {
                self.finish_attempt(attempt.attempt, Outcome::Partial)?;
                Err(why)
            }
        }
    }

    pub(super) fn cancel_files(&mut self, run: &fastgate_queue::RunId) {
        if let Some(Ok(begun)) = self.files.remove(run.as_str()) {
            self.cancel_file_attempts(begun);
        }
    }

    fn cancel_file_attempts(&self, begun: BegunFiles<'s>) {
        for attempt in begun.fresh.into_values().flatten() {
            if let Err(why) = attempt.attempt.end_retired_without_record() {
                crate::frame::emit::write_diagnostic(&Diagnostic::warning(
                    &fastgate_diag::codes::home::PASS_NOT_STORED,
                    why.cause,
                ));
            }
        }
    }
}

fn file_walk(
    driver: &Driver<'_, '_, '_>,
    exit: u8,
    file: &str,
    attempt: &Begun<'_>,
    row: &FileTreeEvidence,
) -> Result<proof::Fresh, String> {
    let counts = match (exit, row.status, row.retry_free) {
        (0 | 1, CaseStatus::Passed, true) => Some(Counts {
            passed: 1,
            ..Counts::default()
        }),
        (1, CaseStatus::Failed, _) => None,
        _ => return Err("this file did not prove a complete retry-free verdict".into()),
    };
    let logs = row.logs.as_ref().map_err(Clone::clone)?;
    let path = driver.work.loaded.root.join(file);
    let Prepared::Command(prepared) = &attempt.prepared else {
        return Err("the test file did not have a command recipe".into());
    };
    proof::verified_walk(driver, logs, prepared, counts, &[path])
}
