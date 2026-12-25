//! Run units side by side, each told its share of the threads, and return results in input order.

use crate::run::{Ctx, Scope, scoped};
use fastgate_diag::findings::result::UnitResult;
use fastgate_diag::{Diagnostic, codes::lint as code};
use fastgate_workspace::check::Unit;

/// An individual unit's scope and time limit.
#[derive(Clone, Copy)]
pub struct Job<'a> {
    pub unit: &'a Unit,
    pub scope: Scope<'a>,
    pub limit: std::time::Duration,
}

/// One result per job. An empty result means native evidence found no eligible changed file.
pub fn run_jobs(jobs: &[Job<'_>], ctx: Ctx<'_>, threads: usize) -> Vec<Option<UnitResult>> {
    let available = fastgate_base::threads::own_or_one();
    let threads = threads.clamp(1, available);
    let lanes = jobs.len().clamp(1, threads);
    let share = threads / lanes;
    results(jobs, lanes, |job| {
        let alone = crate::tools::single_threaded(job.unit.tool);
        let ctx = Ctx {
            threads: if alone { 1 } else { share },
            limit: job.limit,
            ..ctx
        };
        scoped(job.unit, ctx, job.scope)
    })
}

/// What `run` gives for each job. A job whose run panicked did not run, and the others go on.
fn results(
    jobs: &[Job<'_>],
    lanes: usize,
    run: impl Fn(&Job<'_>) -> Option<UnitResult> + Sync,
) -> Vec<Option<UnitResult>> {
    let ended = fastgate_base::parallel::ordered(jobs, lanes, run);
    let ended = ended.into_iter().zip(jobs);
    ended
        .map(|(result, job)| result.unwrap_or_else(|| Some(lost(job.unit))))
        .collect()
}

fn lost(unit: &Unit) -> UnitResult {
    UnitResult::new(&unit.name, unit.tool.name()).not_run(Diagnostic::error(
        &code::TOOL_OUTPUT,
        format!("{}: the unit's run stopped without a result", unit.name),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_diag::findings::Status;
    use fastgate_workspace::check::Tool;
    use std::time::Duration;

    fn unit(name: &str) -> Unit {
        Unit {
            name: name.into(),
            tool: Tool::Ruff,
            root: String::new(),
            paths: Vec::new(),
            launcher: Vec::new(),
            executable: None,
            version: String::new(),
            project_file: None,
            args: Vec::new(),
            clippy: Default::default(),
            incremental: false,
        }
    }

    /// An empty result reads as a unit with nothing to check, so a panic may never give one.
    #[test]
    fn a_unit_whose_run_panicked_is_not_run_and_the_others_keep_their_results() {
        let units = ["a", "b", "c"].map(unit);
        let jobs = units.each_ref().map(|unit| Job {
            unit,
            scope: Scope::Full,
            limit: Duration::ZERO,
        });
        for lanes in [1, 3] {
            let ended = results(&jobs, lanes, |job| {
                assert_ne!(job.unit.name, "b", "simulated");
                None
            });
            assert!(ended[0].is_none() && ended[2].is_none(), "{lanes} lanes");
            let lost = ended[1].as_ref().expect("the unit has a result");
            assert_eq!((lost.name(), lost.status()), ("b", Status::NotRun));
            let codes: Vec<_> = lost.problems().iter().map(|d| d.code.id).collect();
            assert_eq!(codes, [code::TOOL_OUTPUT.id]);
        }
    }
}
