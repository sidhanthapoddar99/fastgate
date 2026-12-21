//! Which pytest processes a run starts.

use super::PytestRunner;
use crate::groups::groups;
use crate::is_test_file;
use crate::near::{self, Change};
use crate::process::Job;
use crate::records::{FileRecord, Records};
use fastgate_run::CaseId;
use fastgate_run::contract::{Filter, RunCtx};
use fastgate_run::width::test_width;
use fastgate_workspace::git::Repo;
use fastgate_workspace::near::Near;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// What a first run takes for the time of one pytest process, and for each byte of a test file, in
/// milliseconds. It measures both for the next run.
const GUESSED_START: f64 = 500.0;
const GUESSED_PER_BYTE: f64 = 0.01;

/// The job of a run of some cases.
pub(super) fn filtered(root: &Path, filter: &Filter) -> Job {
    let id = match filter {
        Filter::Holds(texts) => {
            return Job {
                holds: Some(texts.clone()),
                ..Job::default()
            };
        }
        Filter::Case(id) => &id.0,
    };
    let (file, name) = file_and_name(root, id);
    Job {
        exact_filter: true,
        cases: Some(vec![(file.to_owned(), name.to_owned())]),
        ..Job::only(vec![file.to_owned()])
    }
}

/// The job of some cases near a first failure.
pub(super) fn around(root: &Path, cases: &[CaseId]) -> Job {
    let cases = cases.iter().map(|id| file_and_name(root, &id.0));
    let cases: Vec<_> = cases
        .map(|(file, name)| (file.to_owned(), name.to_owned()))
        .collect();
    let files: BTreeSet<_> = cases.iter().map(|(file, _)| file.clone()).collect();
    Job {
        cases: Some(cases),
        ..Job::only(files.into_iter().collect())
    }
}

/// A file's own name may hold a space, so the part of an ID before one is the file only when that
/// file is there. Without a file pytest finds no case, and the filter takes none.
fn file_and_name<'a>(root: &Path, id: &'a str) -> (&'a str, &'a str) {
    let mut cuts = id
        .match_indices(' ')
        .map(|(at, _)| (&id[..at], &id[at + 1..]));
    let found = cuts.find(|(file, _)| root.join(file).is_file());
    found.unwrap_or((id, ""))
}

/// One job per group. The first takes every file that no other has, so a file that nobody listed
/// still runs. `near` is the file each reads its order from, when the run has a change.
fn split(groups: Vec<Vec<String>>, near: Option<&Path>) -> Vec<Job> {
    let count = groups.len();
    let others = groups.iter().skip(1).flatten().cloned().collect();
    let mut jobs: Vec<_> = groups.into_iter().map(Job::only).collect();
    jobs[0] = Job {
        others,
        ..Job::default()
    };
    for (index, job) in jobs.iter_mut().enumerate() {
        job.worker = Some((index, count));
        job.near = near.map(Path::to_owned);
    }
    jobs
}

/// Starts the scan that places the test files of `groups` against the run's change.
fn scan(ctx: &RunCtx<'_>, records: &Records, groups: &[Vec<String>], file: &Path) -> Option<Near> {
    if ctx.changed.is_empty() {
        return None;
    }
    let needs = records.files.iter();
    let needs = needs.filter_map(|(file, record)| Some((file.clone(), record.needs.clone()?)));
    let change = Change {
        root: ctx.root.to_owned(),
        changed: ctx.changed.to_vec(),
        tests: groups.iter().flatten().cloned().collect(),
        needs: needs.collect(),
    };
    Some(near::start(change, file.to_owned()))
}

impl PytestRunner<'_> {
    /// The processes of a run of every case, side by side. One plain pytest when groups save
    /// nothing or do not work for the project. Groups start the test files nearest the run's
    /// change first, from the scan this starts, which writes its answer to `near`.
    pub(super) fn plan(
        &self,
        ctx: &RunCtx<'_>,
        records: &Records,
        near: &Path,
    ) -> (Vec<Job>, Option<Near>) {
        let width = test_width(self.suite.threads, ctx.width);
        let whole = (vec![Job::default()], None);
        if !self.split || width < 2 || records.alone.is_some() || records.clash.is_some() {
            return whole;
        }
        let groups = match records.files.is_empty() {
            true => groups(&self.guess(ctx), GUESSED_START, width, &[]),
            false => groups(&records.files, records.start, width, &records.groups),
        };
        if groups.len() < 2 {
            return whole;
        }
        let scan = scan(ctx, records, &groups, near);
        let file = scan.as_ref().map(|_| near);
        (split(groups, file), scan)
    }

    /// The files that look like tests, before any run has said which are. A wrong guess costs
    /// balance alone.
    fn guess(&self, ctx: &RunCtx<'_>) -> BTreeMap<String, FileRecord> {
        let cwd = ctx.run.cwd.as_deref().unwrap_or(ctx.root);
        let places: Vec<_> = self.suite.paths.iter().map(|path| cwd.join(path)).collect();
        let files = Repo::open_kept(ctx.root).and_then(|repo| repo.first_files());
        let mut costs = BTreeMap::new();
        for name in files.unwrap_or_default() {
            let path = ctx.root.join(&name);
            let test = is_test_file(&name);
            let asked = places.is_empty() && path.starts_with(cwd)
                || places.iter().any(|place| path.starts_with(place));
            if test && asked {
                let bytes = std::fs::metadata(&path).map_or(0, |found| found.len());
                let ms = bytes as f64 * GUESSED_PER_BYTE;
                costs.insert(
                    name,
                    FileRecord {
                        ms,
                        ..FileRecord::default()
                    },
                );
            }
        }
        costs
    }
}
