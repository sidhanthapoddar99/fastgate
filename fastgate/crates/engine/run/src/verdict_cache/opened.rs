//! The test files of one target that keep their earlier result, decided just before its tool
//! starts, and what the run proved about the others.

use super::check::Checks;
use super::decide::{first_rate, test_draws};
use super::snapshot::{Snapshot, until};
use super::{Pending, Run};
use crate::case::CaseResult;
use crate::opened::Plan;
use crate::session::TargetReport;
use crate::verdict::CaseStatus;
use crate::{CaseId, Reported};
use fastgate_cache::declared::Listing;
use fastgate_cache::ordinary::{PassedCase, PassedFile, Proved, VerdictKey};
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_workspace::config::Reuse;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::SystemTime;

/// The kept test files that a run starts all the same, by path, each with the run that its result
/// is from.
pub(super) type Drawn = BTreeMap<String, String>;

impl Run<'_> {
    /// Which test files of `target` keep their result. `None` when its tool records nothing for
    /// this run, and an error when it could and does not, with the reason. `stepped` says that a
    /// step ran since the target was looked up, so the checkout is looked at again.
    pub(crate) fn plan(&mut self, target: &str, stepped: bool) -> Option<Result<Plan, String>> {
        let run = self.loaded.config.runs.get(target)?;
        let records = self.languages.of(run)?.records(&self.loaded.root, run)?;
        if self.shadow.is_some() || self.loaded.config.reuse != Reuse::Parts {
            return None;
        }
        let pending = self.pending.remove(target)?;
        let plan = records.and_then(|()| self.planned(target, &pending, stepped));
        let drawn = match &plan {
            Ok((_, drawn)) => drawn.clone(),
            Err(_) => Drawn::new(),
        };
        self.pending
            .insert(target.into(), Pending { drawn, ..pending });
        Some(plan.map(|(plan, _)| plan))
    }

    fn planned(
        &mut self,
        target: &str,
        pending: &Pending,
        stepped: bool,
    ) -> Result<(Plan, Drawn), String> {
        let again = match stepped {
            true => Some(self.again(target, pending)?),
            false => None,
        };
        let now = again.as_ref().unwrap_or(&pending.before);
        let whole = now.inputs.whole();
        let whole = whole.ok_or("the target declares its inputs, so it is kept only as a whole")?;
        let key = self.key_of(target, pending, now)?;
        let kept = match pending.sampled.is_some() || !self.store.confirm_verdict(&pending.attempt)
        {
            true => Err("the run checks the target's stored pass".into()),
            false => {
                let configures = |name: &str| self.configures(target, name);
                self.store.kept_files(target, &key, whole, &configures)
            }
        };
        let (mut kept, why) = match kept {
            Ok(kept) => (kept, None),
            Err(why) => (BTreeMap::new(), Some(why)),
        };
        let drawn = self.draw(&mut kept);
        let root = now.files.root().to_str();
        let plan = Plan {
            root: root.ok_or("the checkout's path is not text")?.to_owned(),
            prefix: self.place.repo.prefix.trim_end_matches('/').to_owned(),
            kept,
            why,
        };
        Ok((plan, drawn))
    }

    fn configures(&self, target: &str, name: &str) -> bool {
        let run = self.loaded.config.runs.get(target);
        let language = run.and_then(|run| self.languages.of(run));
        language.is_none_or(|language| language.configures(name))
    }

    /// Takes out of `kept` what this run checks: now and then one test file.
    fn draw(&mut self, kept: &mut BTreeMap<String, PassedFile>) -> Drawn {
        let files: Vec<String> = match self.checks {
            Checks::Every => kept.keys().cloned().collect(),
            _ if test_draws() => kept.keys().cloned().collect(),
            _ if self.drew_a_file => Vec::new(),
            _ => {
                self.drew_a_file = !kept.is_empty();
                let place = first_rate().draw(kept.len());
                place
                    .and_then(|at| kept.keys().nth(at).cloned())
                    .into_iter()
                    .collect()
            }
        };
        let taken = files.into_iter().filter_map(|file| {
            let origin = kept.remove(&file)?.origin;
            Some((file, origin))
        });
        taken.collect()
    }

    /// The target's inputs after its steps, which may have made files.
    fn again(&self, target: &str, pending: &Pending) -> Result<Snapshot, String> {
        let place = Arc::clone(&self.place);
        let listing = Listing::after(place, &pending.before.files, until());
        let listing = listing.map_err(|why| why.0)?;
        let (environment, launched) = (&pending.environment, &pending.launched);
        let reader = self.reader();
        let now = reader.snapshot(target, environment, launched, &listing);
        now.map_err(|why| why.0)
    }

    fn key_of(
        &self,
        target: &str,
        pending: &Pending,
        now: &Snapshot,
    ) -> Result<VerdictKey, String> {
        let keys = self.keys(target, &pending.environment, now);
        Ok(keys.ok_or("the target has no key of its own")?.own)
    }

    /// Stores what each test file opened, when the checkout, `after`, did not change while the run
    /// went. Says why none can keep its result, when that is so.
    pub(super) fn keep_files(
        &mut self,
        target: &TargetReport,
        pending: &Pending,
        after: &Snapshot,
    ) -> Option<String> {
        let opened = target.opened.as_ref()?;
        let recorded = opened.recorded.clone()?;
        // An error outside the cases can be the end of a test file whose cases all passed.
        if target.ended_outside_its_cases() {
            return Some("an error outside the cases ended the run".into());
        }
        let passed = opened.ran.iter().filter_map(|(file, ran)| {
            let cases = green(ran, target)?;
            let passed = PassedFile {
                origin: self.run_id.into(),
                saved: SystemTime::now(),
                cases,
            };
            Some((file.clone(), passed))
        });
        let proved = Proved {
            recorded,
            passed: passed.collect(),
            kept: &opened.kept.keys().cloned().collect(),
            configures: &|name| self.configures(&target.name, name),
        };
        let whole = after.inputs.whole()?;
        let key = self.key_of(&target.name, pending, after).ok()?;
        let kept = self.store.keep_files(&target.name, &key, whole, proved);
        kept.err().map(|why| why.0)
    }

    /// Deletes the target's passes when a test file failed that would have kept its result, and
    /// says so. `unchanged` says whether the checkout stayed as it was.
    pub(super) fn check_files(
        &mut self,
        target: &TargetReport,
        pending: &Pending,
        unchanged: bool,
    ) {
        let Some(opened) = target.opened.as_ref().filter(|_| unchanged) else {
            return;
        };
        let red = |(file, _): &(&String, &String)| {
            let ran = opened.ran.get(*file);
            ran.is_some_and(|ran| !ran.is_empty() && green(ran, target).is_none())
        };
        let Some((file, origin)) = pending.drawn.iter().find(red) else {
            return;
        };
        let reason = "a test file failed although nothing that it opened had changed";
        let said = match self.store.distrust_verdict(&pending.attempt, reason) {
            Ok(_) => "fastgate deleted every stored pass of the target",
            Err(_) => {
                "The stored result could not be deleted. Run with `--no-cache` until the cache folder can be written"
            }
        };
        let shown = super::run_redactor(&self.loaded.config, None).apply(file);
        self.wrong.push(Diagnostic::warning(
            &code::STORED_PASS_WRONG,
            format!(
                "`{shown}` of `{}` ran fresh to check its result from run {origin}, and it failed. \
                 {said}",
                target.name
            ),
        ));
    }
}

/// The cases of one test file when each of them passed at the first try or was skipped.
fn green(ran: &[CaseResult], target: &TargetReport) -> Option<Vec<PassedCase>> {
    let mut judged = target.cases.iter();
    let passed: BTreeSet<&CaseId> = judged
        .by_ref()
        .filter(|case| case.status == CaseStatus::Passed)
        .map(|case| &case.result.id)
        .collect();
    let good = |row: &CaseResult| {
        row.retry_free() && (row.reported == Reported::Skipped || passed.contains(&row.id))
    };
    let case = |row: &CaseResult| PassedCase {
        id: row.id.0.clone(),
        skipped: row.reported == Reported::Skipped,
        took: row.duration,
    };
    let all = !ran.is_empty() && ran.iter().all(good);
    all.then(|| ran.iter().map(case).collect())
}
