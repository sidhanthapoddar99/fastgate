//! Run units concurrently in disjoint CPU lanes and return results in input order.

use crate::result::UnitResult;
use crate::run::{Ctx, Scope, scoped};
use crate::tool::Tool;
use crate::unit::Unit;
use fastgate_diag::{Diagnostic, codes::lint as code};
use std::sync::Mutex;

pub fn run_all(units: &[Unit], ctx: Ctx<'_>, cores: usize) -> Vec<UnitResult> {
    let jobs: Vec<_> = units
        .iter()
        .map(|unit| Job {
            unit,
            scope: Scope::Full,
            limit: ctx.limit,
        })
        .collect();
    run_jobs(&jobs, ctx, cores)
        .into_iter()
        .zip(units)
        .map(|(result, unit)| result.unwrap_or_else(|| lost(unit)))
        .collect()
}

/// An individual unit's scope and time limit.
pub struct Job<'a> {
    pub unit: &'a Unit,
    pub scope: Scope<'a>,
    pub limit: std::time::Duration,
}

/// One result per job. An empty result means native evidence found no eligible changed file.
pub fn run_jobs(jobs: &[Job<'_>], ctx: Ctx<'_>, cores: usize) -> Vec<Option<UnitResult>> {
    let available = std::thread::available_parallelism().map_or(1, usize::from);
    let cores = cores.clamp(1, available);
    let lanes = jobs.len().clamp(1, cores);
    let share = cores / lanes;
    let work = Work {
        jobs,
        next: Mutex::new(0),
        results: Mutex::new(vec![Publication::Pending; jobs.len()]),
    };
    let _ =
        fastgate_diag::findings::pool::workers(lanes, &|lane| work.lane(ctx, lane * share, share));
    work.results
        .into_inner()
        .unwrap_or_else(|p| p.into_inner())
        .into_iter()
        .zip(jobs)
        .map(|(r, job)| match r {
            Publication::Pending => Some(lost(job.unit)),
            Publication::Finished(result) => result,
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
    Finished(Option<UnitResult>),
}

impl Work<'_> {
    fn lane(&self, ctx: Ctx<'_>, offset: usize, share: usize) {
        let affinity = if ctx.control.inherit_affinity {
            Ok(())
        } else {
            crate::process::set_lane(offset, share)
        };
        while let Some(index) = self.take() {
            let job = &self.jobs[index];
            let unit = job.unit;
            let threads = if unit.tool == Tool::Mypy { 1 } else { share };
            let result = match &affinity {
                Ok(()) => scoped(
                    unit,
                    Ctx {
                        threads,
                        limit: job.limit,
                        ..ctx
                    },
                    job.scope,
                ),
                Err(e) => Some(UnitResult::new(&unit.name, unit.tool.name()).not_run(
                    Diagnostic::error(
                        &code::TOOL_MISSING,
                        format!("the unit's core grant could not be applied: {e}"),
                    ),
                )),
            };
            self.results.lock().unwrap_or_else(|p| p.into_inner())[index] =
                Publication::Finished(result);
        }
    }

    fn take(&self) -> Option<usize> {
        let mut next = self.next.lock().unwrap_or_else(|p| p.into_inner());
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
