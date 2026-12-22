//! Run units side by side, each told its share of the threads, and return results in input order.

use crate::run::{Ctx, Scope, scoped};
use fastgate_base::sync::lock;
use fastgate_diag::findings::result::UnitResult;
use fastgate_diag::{Diagnostic, codes::lint as code};
use fastgate_workspace::check::Unit;
use std::sync::Mutex;

/// An individual unit's scope and time limit.
#[derive(Clone, Copy)]
pub struct Job<'a> {
    pub unit: &'a Unit,
    pub scope: Scope<'a>,
    pub limit: std::time::Duration,
}

/// One result per job. An empty result means native evidence found no eligible changed file.
pub fn run_jobs(jobs: &[Job<'_>], ctx: Ctx<'_>, threads: usize) -> Vec<Option<UnitResult>> {
    let available = std::thread::available_parallelism().map_or(1, usize::from);
    let threads = threads.clamp(1, available);
    let lanes = jobs.len().clamp(1, threads);
    let share = threads / lanes;
    let work = Work {
        jobs,
        next: Mutex::new(0),
        results: Mutex::new(vec![Publication::Pending; jobs.len()]),
    };
    let _ = crate::pool::workers(lanes, &|_| work.lane(ctx, share));
    work.results
        .into_inner()
        .unwrap_or_else(|p| p.into_inner())
        .into_iter()
        .zip(jobs)
        .map(|(r, job)| match r {
            Publication::Pending => Some(lost(job.unit)),
            Publication::Finished(result) => result.map(|result| *result),
        })
        .collect()
}

struct Work<'a> {
    jobs: &'a [Job<'a>],
    next: Mutex<usize>,
    results: Mutex<Vec<Publication>>,
}

#[derive(Clone)]
enum Publication {
    Pending,
    Finished(Option<Box<UnitResult>>),
}

impl Work<'_> {
    fn lane(&self, ctx: Ctx<'_>, share: usize) {
        while let Some(index) = self.take() {
            let job = &self.jobs[index];
            let threads = if crate::tools::single_threaded(job.unit.tool) {
                1
            } else {
                share
            };
            let ctx = Ctx {
                threads,
                limit: job.limit,
                ..ctx
            };
            let result = scoped(job.unit, ctx, job.scope);
            lock(&self.results)[index] = Publication::Finished(result.map(Box::new));
        }
    }

    fn take(&self) -> Option<usize> {
        let mut next = lock(&self.next);
        (*next < self.jobs.len()).then(|| {
            *next += 1;
            *next - 1
        })
    }
}

fn lost(unit: &Unit) -> UnitResult {
    UnitResult::new(&unit.name, unit.tool.name()).not_run(Diagnostic::error(
        &code::TOOL_OUTPUT,
        format!("{}: the unit's run stopped without a result", unit.name),
    ))
}
