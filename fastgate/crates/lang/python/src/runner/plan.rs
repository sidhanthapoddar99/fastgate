//! Which pytest processes a run starts.

use super::PytestRunner;
use crate::groups::groups;
use crate::is_test_file;
use crate::process::Job;
use crate::records::{FileRecord, Records};
use fastgate_base::path::slashes;
use fastgate_run::CaseId;
use fastgate_run::contract::{Filter, RunCtx};
use fastgate_run::width::test_width;
use fastgate_workspace::git::Repo;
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
        Filter::Files(selection) => {
            return match selection.only() {
                Some(files) => Job::only(files),
                None => Job {
                    whole_files: selection.files(),
                    holds: Some(selection.names()),
                    ..Job::default()
                },
            };
        }
        Filter::Case(id) => id,
    };
    Job {
        exact_filter: true,
        ..of_cases(root, std::slice::from_ref(id))
    }
}

/// The job of `cases` alone, in the files that they can be in. pytest compares whole IDs, because
/// only it knows which file a case is in. A file that is not there holds no case, and the filter
/// takes none.
pub(super) fn of_cases(root: &Path, cases: &[CaseId]) -> Job {
    let files = |id: &CaseId| match id.in_files(root) {
        files if files.is_empty() => vec![id.0.clone()],
        files => files.iter().map(|(file, _)| (*file).to_owned()).collect(),
    };
    let files: BTreeSet<_> = cases.iter().flat_map(files).collect();
    Job {
        cases: Some(cases.iter().map(|id| id.0.clone()).collect()),
        ..Job::only(files.into_iter().collect())
    }
}

/// One job per group. The first takes every file that no other has, so a file that nobody listed
/// still runs. Each keeps the project's own order, also in a run over a change: a failure is certain
/// at once only when the files that ran before its file in the last pass did so again.
fn split(groups: Vec<Vec<String>>) -> Vec<Job> {
    let count = groups.len();
    let others = groups.iter().skip(1).flatten().cloned().collect();
    let mut jobs: Vec<_> = groups.into_iter().map(Job::only).collect();
    jobs[0] = Job {
        others,
        ..Job::default()
    };
    for (index, job) in jobs.iter_mut().enumerate() {
        job.worker = Some((index, count));
    }
    jobs
}

impl PytestRunner<'_> {
    /// The processes of a run of every case, side by side. One plain pytest when groups save
    /// nothing or do not work for the project.
    pub(super) fn plan(&self, ctx: &RunCtx<'_>, records: &Records) -> Vec<Job> {
        let width = test_width(self.suite.parallel, ctx.width);
        let whole = vec![Job::default()];
        if !self.split || records.alone.is_some() || records.clash.is_some() {
            return whole;
        }
        if width == 1 {
            return self.lone_worker(ctx, records).unwrap_or(whole);
        }
        let groups = match records.files.is_empty() {
            true => groups(&self.guess(ctx), GUESSED_START, width, &[]),
            false => groups(&records.files, records.start, width, &records.groups),
        };
        if groups.len() < 2 {
            return whole;
        }
        split(groups)
    }

    /// A second process can take the tail only when the first one began
    /// with file claims and a worker identity. Use the same cost threshold
    /// as a two-process start, and leave linked files together.
    fn lone_worker(&self, ctx: &RunCtx<'_>, records: &Records) -> Option<Vec<Job>> {
        if !self.suite.parallel
            || self.suite.runs_controller()
            || !ctx.shares_slots()
            || records.files.len() < 2
            || records.files.values().any(|file| file.needs.is_some())
        {
            return None;
        }
        let pair = groups(&records.files, records.start, 2, &records.groups);
        (pair.len() == 2).then(|| split(vec![Vec::new()]))
    }

    /// The files that look like tests, before any run has said which are. A wrong guess costs
    /// balance alone.
    fn guess(&self, ctx: &RunCtx<'_>) -> BTreeMap<String, FileRecord> {
        let cwd = ctx.run.cwd.as_deref().unwrap_or(ctx.root);
        let places: Vec<_> = self.suite.paths.iter().map(|path| cwd.join(path)).collect();
        let files = Repo::open_kept(ctx.root).and_then(|repo| repo.first_files());
        let asked = |name: &str| {
            let path = ctx.root.join(name);
            places.is_empty() && path.starts_with(cwd)
                || places.iter().any(|place| path.starts_with(place))
        };
        sizes(ctx.root, &files.unwrap_or_default(), &asked)
    }
}

/// Those of `files` that look like tests and are `asked` for, with a time from their size. pytest
/// names a file by the way it came to it, so one in a folder that a link leads to has a second name.
/// Both are in one group, because only pytest knows which it takes.
fn sizes(
    root: &Path,
    files: &[String],
    asked: &dyn Fn(&str) -> bool,
) -> BTreeMap<String, FileRecord> {
    let links = links(root, files);
    let mut costs = BTreeMap::new();
    for name in files.iter().filter(|name| is_test_file(name)) {
        let behind = |(folder, link): &(String, String)| {
            Some(format!("{link}{}", name.strip_prefix(folder)?))
        };
        let names: Vec<_> = links.iter().filter_map(behind).collect();
        if asked(name) || names.iter().any(|name| asked(name)) {
            let bytes = std::fs::metadata(root.join(name)).map_or(0, |found| found.len());
            let mut cost = FileRecord {
                ms: bytes as f64 * GUESSED_PER_BYTE,
                ..FileRecord::default()
            };
            costs.insert(name.clone(), cost.clone());
            (cost.ms, cost.needs) = (0.0, Some(name.clone()));
            costs.extend(names.into_iter().map(|name| (name, cost.clone())));
        }
    }
    costs
}

/// Each folder of the project that a link in it leads to, with the link. Git lists no folder, so a
/// name that is one is a link, or a repository of its own.
fn links(root: &Path, files: &[String]) -> Vec<(String, String)> {
    let whole = root.canonicalize().unwrap_or_else(|_| root.to_owned());
    let link = |name: &String| {
        let path = Some(root.join(name)).filter(|path| path.is_dir())?;
        let folder = slashes(path.canonicalize().ok()?.strip_prefix(&whole).ok()?)?;
        let (folder, link) = (format!("{folder}/"), format!("{name}/"));
        (!link.starts_with(&folder)).then_some((folder, link))
    };
    files.iter().filter_map(link).collect()
}

#[cfg(all(test, unix))]
mod tests;
