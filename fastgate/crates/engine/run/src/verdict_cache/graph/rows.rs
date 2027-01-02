//! The rows that a run writes into the graph: what each target ran over, what it found and how it
//! ended.

use super::super::compiled::Extras;
use super::super::created::CreatedKeys;
use super::super::filtered::places;
use super::super::proof::Proved;
use super::super::{Choice, Pending, Run, Snapshot};
use crate::CaseResult;
use crate::session::TargetReport;
use crate::verdict::{CaseStatus, TargetStatus};
use fastgate_cache::graph::{Built, End, Facts, Origin, Over, Row, RunFact, Things, Verdict};
use fastgate_cache::ordinary::{CaseNames, VerdictKey, facts};
use std::path::PathBuf;

/// A target that ran, and the files that its end is told of.
#[derive(Clone, Copy)]
struct Ran<'p> {
    pending: &'p Pending,
    choice: &'p Choice,
    files: &'p Snapshot,
}

impl Run<'_> {
    /// Keeps the row of `target`, whose files stood still while it ran and whose build read
    /// `extras`. `proved` is the pass that its report proves. Where the run `created` files that the
    /// target counts, the next run finds them, so the same end is one of that work too.
    pub(in crate::verdict_cache) fn graph_rows(
        &mut self,
        target: &TargetReport,
        (pending, created): (&Pending, Option<(&CreatedKeys, &Snapshot)>),
        evidence: (Option<&Extras>, Option<&Proved>),
    ) -> bool {
        if target.reused.is_some() || self.graph_beside().is_none() {
            return false;
        }
        let over = Ran {
            pending,
            choice: &pending.choice,
            files: &pending.before,
        };
        match self.row(target, over, evidence) {
            Ok(row) => self.graph.rows.push(row),
            Err(why) => {
                self.graph_lacks(&target.name, why);
                return false;
            }
        }
        let choice = created.map(|(created, after)| (created.choice(&pending.choice), after));
        if let Some((choice, after)) = &choice
            && choice.failed.selector != pending.choice.failed.selector
        {
            let left = Ran {
                pending,
                choice,
                files: after,
            };
            // The graph compares this work against the start of the original attempt.
            if let Ok(row) = self.row(target, left, evidence)
                && let Some(beside) = self.graph_beside()
            {
                beside.start(row.work());
                self.graph.rows.push(row);
            }
        }
        true
    }

    fn row(
        &self,
        target: &TargetReport,
        ran: Ran<'_>,
        (extras, proved): (Option<&Extras>, Option<&Proved>),
    ) -> Result<Row, &'static str> {
        let name = target.name.as_str();
        if self.always_runs(name) && self.always == super::super::Always::Runs {
            return Err("nothing vouches for what the target reads");
        }
        let (end, found, complete) = match proved {
            Some(proved) => self.found_green(name, proved),
            None if !self.names_all(target, ran.pending) => {
                return Err("its report does not name all that it rests on");
            }
            None => match self.coverage.get(name) {
                Some(over) => (End::Red, Things::checked(&over.files), true),
                None => found_red(target)?,
            },
        };
        let choice = ran.choice;
        let key = self.work_key(name, choice);
        let root = &self.loaded.root;
        let facts = self.graph_facts(ran.files);
        let inputs = ran.files.inputs().stamps();
        let held = Things::held(key, inputs, &facts);
        let found = found.and_programs(&target.binaries);
        let told = self.decisions.get(name).map(|(_, note)| &note.told);
        let numbers = told.map(|told| (told.work, told.evidence));
        let (work, evidence) = numbers.unwrap_or_default();
        let origin = Origin {
            run: self.run_id.to_owned(),
            work,
            evidence,
            checkout: None,
        };
        let built = built(target, choice);
        let row = Row::new(
            (self.graph_work(name, choice), key),
            end,
            (self.asked(name), built),
            (held, found, complete),
            origin,
        );
        let files = Over::new(self.graph_root(), &ran.files.files);
        let note = self.decisions.get(name).map(|(_, note)| note);
        let previous = note.and_then(|note| note.previous.as_ref());
        let row = row.with_facts(facts).over(files).explaining(
            ran.files.inputs_arc(),
            previous,
            &|text| self.redactor().protects(text),
        );
        let row = match proved {
            Some(proved) => row.with_verdict(self.verdict(target, proved)),
            None => row,
        };
        // A failure counts at once. A green may rest on a service that breaks before its end.
        let row = match end == End::Green && self.borrows(name) {
            true => row.waits(),
            false => row,
        };
        // A path that a log would mask stands nowhere in the graph.
        let shown = |(path, _): &(PathBuf, _)| !self.redactor().protects(&path.to_string_lossy());
        let row = match target.held_by.iter().all(shown) {
            true => row.held_by(root, &target.held_by),
            false => row,
        };
        let read = extras
            .into_iter()
            .flat_map(|extras| &extras.stamps)
            .chain(&ran.pending.kept_program_observed);
        let row = row.rests_on(root, read, &ran.pending.observed);
        let row = match target
            .compiled_inputs
            .as_ref()
            .and_then(|inputs| inputs.scripts.as_ref())
        {
            Some(scripts) if proved.is_some() => {
                row.script_watches(root, scripts.digest, &scripts.watched)
            }
            _ => row,
        };
        let row = match proved.and_then(|proved| proved.report.as_ref()) {
            Some(report) => row.with_report(report),
            None => row,
        };
        Ok(row)
    }

    /// What the look `files` found that no file holds. The value of an image is its ID, and of every
    /// other fact only what stands for it goes into the graph.
    fn graph_facts(&self, files: &Snapshot) -> Facts {
        let all = files.facts();
        let resources = all.iter().map(|(name, _)| self.resource_of(name));
        let resources: Vec<_> = resources.collect();
        let known = all.iter().zip(&resources).map(|((name, value), of)| {
            let known = match of {
                Some(of) => RunFact::Resource {
                    key: value,
                    settings: &of.settings,
                    shared: of.shared,
                },
                None if facts::image_name(name).is_some() => RunFact::Open(value),
                None => RunFact::Private(value),
            };
            (name.as_str(), known)
        });
        self.store.graph_facts(&self.loaded.root, known)
    }

    fn found_green(&self, target: &str, proved: &Proved) -> (End, Things, bool) {
        if let Some(over) = self.coverage.get(target) {
            return (End::Green, Things::checked(&over.files), true);
        }
        let (names, counts) = (&proved.names, &proved.pass.counts);
        let complete =
            names.passed.len() == counts.passed.get() && names.skipped.len() == counts.skipped;
        (End::Green, Things::cases(names), complete)
    }

    /// What a later run needs of the green `proved` of `target`, beside the names of what it found.
    fn verdict(&self, target: &TargetReport, proved: &Proved) -> Verdict {
        let name = target.name.as_str();
        let filter = self.filters.on(name);
        let left_over = filter.map(|filter| places(filter, &target.unmatched));
        Verdict {
            built_with: target.built_with.clone(),
            counts: proved.pass.counts,
            cases: (!self.coverage.contains_key(name)).then(|| proved.pass.cases.clone()),
            left_over: left_over.unwrap_or_default(),
        }
    }
}

/// What a target found that proved no pass, although its report names all that it rests on.
fn found_red(target: &TargetReport) -> Result<(End, Things, bool), &'static str> {
    let end = match target.status {
        TargetStatus::Failed => End::Red,
        _ if target.cases.iter().any(|case| tried_again(&case.result)) => End::Flaky,
        _ => return Err("its report proves no pass and no failure"),
    };
    let of = |status| {
        let cases = target
            .cases
            .iter()
            .filter(move |case| case.status == status);
        cases.map(|case| &case.result.id.0)
    };
    let names = CaseNames {
        passed: of(CaseStatus::Passed).cloned().collect(),
        skipped: target.skipped_cases.iter().map(|id| id.0.clone()).collect(),
    };
    let judged = of(CaseStatus::Failed).count() + names.passed.len();
    let complete = judged == target.cases.len() && names.skipped.len() == target.skipped;
    let found = Things::cases(&names).and_failed(of(CaseStatus::Failed));
    Ok((end, found, complete))
}

/// Whether the runner said that `case` failed before its last try.
fn tried_again(case: &CaseResult) -> bool {
    !case.earlier.is_empty() || case.retries.is_some_and(|retries| retries > 0)
}

/// How the tests of `target` were really built. The part of the key that names the group's members
/// and features stands for them.
fn built(target: &TargetReport, choice: &Choice) -> Built {
    match target.build_mode {
        None => Built::OneWay,
        Some("group" | "whole") => group_of(choice.grouped.as_ref().unwrap_or(&choice.key)),
        Some(_) => Built::Alone,
    }
}

/// The build with the group that `key` names.
pub(in crate::verdict_cache) fn group_of(key: &VerdictKey) -> Built {
    let action = key.parts.get("action").cloned();
    Built::Group(action.unwrap_or_default().into_bytes())
}
