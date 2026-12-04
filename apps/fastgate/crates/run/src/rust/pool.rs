//! Run one case per child, with one bounded set of launch workers per target.

use super::harness::{Case, Completed};
use crate::case::{CaseId, CaseResult};
use crate::contract::{CasePriority, ResultSink, RunCtx};
use crate::process::{Retire, finish_case_group, owned};
use fastgate_diag::{Diagnostic, codes::run as code};
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Mutex, mpsc};
use std::time::Instant;

#[derive(Default)]
pub(super) struct Run {
    pub rows: Vec<CaseResult>,
    pub faults: Vec<Diagnostic>,
    pub first_failure: Option<CaseId>,
}

pub(super) fn execute(
    ctx: &RunCtx<'_>,
    mut jobs: Vec<&Case<'_>>,
    requested_width: u32,
    deadline: Instant,
    fail_fast: bool,
    case_wrap: &[String],
    sink: &mut dyn ResultSink,
) -> Run {
    let mut run = Run::default();
    if jobs.is_empty() {
        return run;
    }
    if let Err(why) = ctx.launcher.authorize_native_cases(deadline) {
        run.faults.push(*why);
        return run;
    }
    let started = Instant::now();
    order(&mut jobs, ctx.case_order, |case| &case.id);
    let width = (requested_width as usize).min(jobs.len());
    let jobs = Mutex::new(Jobs {
        next: jobs.into_iter(),
        stopped: false,
    });
    let mut output_left = 16 * 1024 * 1024;
    std::thread::scope(|scope| {
        let (send, receive) = mpsc::sync_channel::<(Completed, bool)>(width);
        for worker in 0..width {
            let job_queue = &jobs;
            let send = send.clone();
            let started = std::thread::Builder::new()
                .name(format!("rust-case-{worker}"))
                .spawn_scoped(scope, move || {
                    while let Some(case) = claim(job_queue) {
                        if Instant::now() >= deadline {
                            if stop(job_queue) {
                                let why = super::remaining(ctx, deadline)
                                    .expect_err("expired target deadline");
                                let _ = send.send((Completed::fault(*why), false));
                            }
                            break;
                        }
                        let done =
                            catch_unwind(AssertUnwindSafe(|| case.run(ctx, deadline, case_wrap)))
                                .unwrap_or_else(|_| {
                                    owned::block_launches();
                                    Completed::fault(Diagnostic::error(
                                        &code::INTERRUPTED,
                                        "a Rust case launcher stopped unexpectedly",
                                    ))
                                });
                        let first = fail_fast && done.failed() && stop(job_queue);
                        if owned::launches_blocked() {
                            stop(job_queue);
                        }
                        if send.send((done, first)).is_err() {
                            stop(job_queue);
                            break;
                        }
                    }
                });
            if let Err(error) = started {
                run.faults.push(Diagnostic::error(
                    &code::CANNOT_START,
                    format!("could not start a Rust case worker: {error}"),
                ));
                stop(&jobs);
                break;
            }
        }
        drop(send);
        for (done, first) in receive {
            run.faults.extend(done.faults);
            if let Some(mut row) = done.row {
                let keep = row
                    .output
                    .floor_char_boundary(row.output.len().min(output_left));
                row.output_bytes_dropped += row.output.len() - keep;
                row.output.truncate(keep);
                output_left -= keep;
                if first {
                    run.first_failure = Some(row.id.clone());
                }
                sink.case(row.clone());
                run.rows.push(row);
            }
        }
    });
    ctx.launcher.note(&format!(
        "native pool: {} cases with {width} workers in {:.6}s",
        run.rows.len(),
        started.elapsed().as_secs_f64(),
    ));
    let (retired, why) = finish_case_group();
    if retired != Retire::Clean {
        run.faults.push(Diagnostic::error(
            &code::INTERRUPTED,
            format!("the Rust case group did not retire cleanly ({retired:?})"),
        ));
    }
    if let Some(why) = why {
        run.faults.push(Diagnostic::error(&code::INTERRUPTED, why));
    }
    run
}

struct Jobs<'a, 'b> {
    next: std::vec::IntoIter<&'a Case<'b>>,
    stopped: bool,
}

fn claim<'a, 'b>(jobs: &Mutex<Jobs<'a, 'b>>) -> Option<&'a Case<'b>> {
    let mut jobs = jobs
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if jobs.stopped { None } else { jobs.next.next() }
}

fn stop(jobs: &Mutex<Jobs<'_, '_>>) -> bool {
    let mut jobs = jobs
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    !std::mem::replace(&mut jobs.stopped, true)
}

fn order<T>(cases: &mut [T], history: &[CasePriority], id: impl Fn(&T) -> &CaseId) {
    let history: BTreeMap<_, _> = history.iter().map(|entry| (&entry.case, entry)).collect();
    cases.sort_by_cached_key(|case| {
        let prior = history.get(id(case));
        Reverse((
            prior.is_some_and(|p| p.last_failed),
            prior.and_then(|p| p.p95),
        ))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_recent_failure_precedes_a_slow_pass_and_ties_keep_inventory_order() {
        let [a, b, c, d] = ["a", "b", "c", "d"].map(|name| CaseId(name.into()));
        let priors = [
            CasePriority {
                case: b.clone(),
                last_failed: true,
                p95: Some(Duration::from_secs(1)),
            },
            CasePriority {
                case: d.clone(),
                last_failed: false,
                p95: Some(Duration::from_secs(8)),
            },
        ];
        let mut ids = [a.clone(), b.clone(), c.clone(), d.clone()];
        order(&mut ids, &priors, |id| id);
        assert_eq!(ids, [b, d, a, c]);
    }
}
