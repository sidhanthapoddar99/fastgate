//! Run the selected checks inside the queue's owned process tree.

mod check;
pub(super) mod report;
pub(super) mod schedule;

use super::super::queue;
use super::probe::Observation;
use super::{Kind, cache, header, history, pick::Pick};
use crate::frame::emit::Printed;
use crate::frame::spec::{Ctx, Exit, Failure, Outcome};
use fastgate_config::Loaded;
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_git::Repo;
use fastgate_lint::{Tool, Unit};
use fastgate_queue::launch::{Interrupt, StartWait};
use fastgate_queue::{Ask, Class, Ended, Finished, Launch, Priority, Queue, Request, RunId, Wait};
pub(super) use report::publish;

pub(super) use check::{Checked, SharedChecks, check, hit_report};

#[allow(clippy::too_many_arguments)]
pub(super) fn run(
    ctx: &Ctx<'_>,
    reference: &str,
    loaded: &Loaded,
    repo: &Repo,
    pick: &Pick,
    observed: &Observation,
    binding: &str,
    access: cache::Access,
    confirm: impl FnOnce() -> Result<(), Failure>,
) -> Result<Outcome, Failure> {
    let home = fastgate_home::Home::open(&fastgate_home::locate()?)?;
    let project = crate::runview::project_id_with(loaded, || Ok(repo.common_dir()?))?;
    let (mut queue, mut warnings) = queue::open_for(&home)?;
    warnings.extend(home.warnings().iter().cloned());
    let (cap, checkout_cap) = queue::project::caps(&queue, loaded, &mut warnings)?;
    match queue.enclosing_for_run(ctx.run_worker.is_some())? {
        Some(lease) => {
            lease.verify_share(project.as_str(), &repo.top, cap, checkout_cap)?;
            Ok(check(
                ctx.json,
                reference,
                loaded,
                repo,
                pick,
                observed,
                &lease,
                &home,
                &project,
                (access == cache::Access::Ordinary).into(),
                access,
                None,
                SharedChecks::default(),
                confirm,
            )?
            .outcome
            .diagnostics(loaded.warnings.iter().cloned())
            .diagnostics(warnings))
        }
        None if ctx.run_worker.is_some() => Err(fault(format!(
            "the {} worker has no verified lease",
            pick.kind.name()
        ))),
        None => {
            let budget = queue.limits.budget(&queue.machine()?)?;
            let limit = cap.strictest(checkout_cap).resolved(&budget);
            let jobs = pick.jobs(loaded);
            let has_clippy = jobs.iter().any(|job| job.unit.tool == Tool::Clippy);
            let planned = if has_clippy {
                Kind::Typecheck
            } else {
                pick.kind
            };
            let initial = planned.initial_memory();
            let estimate = if queue.child_memory_budget().is_none() {
                queue::fixture_memory(&queue, "FG_TEST_NATIVE_MEMORY_MIB", initial)
            } else {
                initial
            };
            let memory =
                queue.cold_memory_for_run(estimate.min(limit.memory.unwrap_or(u64::MAX)))?;
            let units = || jobs.iter().map(|job| job.unit);
            let threads_max = queue.child_thread_share().map_or_else(
                || standalone_threads_max(units()),
                |share| nested_threads_max(units(), share),
            );
            if threads_max < 4 && matches!(jobs.as_slice(), [job] if job.unit.tool == Tool::Tsc) {
                queue.enable_compiler_loan();
            }
            let mut request = Request {
                run: RunId::generate(),
                project: project.as_str().to_owned(),
                worktree: repo.top.clone(),
                target: pick.kind.name().to_owned(),
                class: Class::Edit,
                priority: Priority::Normal,
                cap,
                expected_ms: None,
                checkout_cap,
                ask: Ask {
                    threads_min: 1,
                    threads_max,
                    memory,
                    temp: None,
                    slots: Default::default(),
                    locks: Default::default(),
                    alone: false,
                },
            };
            let wait = jobs
                .iter()
                .map(|job| job.limit)
                .min()
                .unwrap_or(fastgate_config::DEFAULT_TIMEOUT);
            let plan = [binding]
                .into_iter()
                .chain(access.binding())
                .collect::<Vec<_>>();
            let forecast = history::Forecast::load(&queue, &mut request, loaded, pick, access)?;
            let resources = Resources {
                request,
                forecast,
                wait,
            };
            let Settled {
                report,
                receipt,
                measured,
            } = start(ctx, reference, pick, &queue, resources, &plan)?;
            observed
                .receipts
                .add(receipt.live)
                .map_err(|_| super::probe::drift("native check receipts could not be combined"))?;
            observed.cache_records.replace(receipt.cache);
            observed.fifo.set(receipt.fifo);
            if receipt.defer_warm
                && (access != cache::Access::TreeProbe || report.exit_code(ctx.json) != 0)
            {
                return Err(fault(
                    "a native worker deferred without a warm lookup request",
                ));
            }
            observed.defer_warm.set(receipt.defer_warm);
            observed.history.replace(measured);
            Ok(report)
        }
    }
}

fn standalone_threads_max<'a>(units: impl IntoIterator<Item = &'a Unit>) -> u32 {
    if units
        .into_iter()
        .all(|unit| matches!(unit.tool, Tool::Rustfmt | Tool::Mypy))
    {
        1
    } else {
        u32::MAX
    }
}

fn nested_threads_max<'a>(units: impl IntoIterator<Item = &'a Unit>, share: u32) -> u32 {
    let mut lanes = 0_u32;
    for unit in units {
        let width = match unit.tool {
            // A child's grant stays held through retirement. Leave room for peers even
            // when the first typechecker reaches admission before they do.
            Tool::Tsc | Tool::Ty => share.clamp(1, 4),
            Tool::Mypy => 1,
            // These tools can use additional threads for file work.
            Tool::Oxlint | Tool::Oxfmt | Tool::Ruff | Tool::Clippy => return u32::MAX,
            Tool::Rustfmt => 1,
        };
        lanes = lanes.max(width);
    }
    lanes.max(1)
}

struct Resources {
    request: Request,
    forecast: Option<history::Forecast>,
    wait: std::time::Duration,
}

struct Settled {
    report: Outcome,
    receipt: report::Evidence,
    measured: Option<history::Pending>,
}

fn start(
    ctx: &Ctx<'_>,
    reference: &str,
    pick: &Pick,
    queue: &Queue,
    resources: Resources,
    plan: &[&str],
) -> Result<Settled, Failure> {
    let Resources {
        mut request,
        forecast,
        wait,
    } = resources;
    let mut warnings: Vec<_> = queue
        .fit_default_memory(&mut request)
        .map_err(queue_fault)?
        .into_iter()
        .collect();
    let (run, target) = (request.run.clone(), request.target.clone());
    let mut lease = queue
        .admit(
            request,
            Wait::Until(StartWait::deadline_after(wait)?),
            &mut |verdict| {
                ctx.admission.observe(&run, &target, verdict);
            },
        )
        .map_err(queue_fault)?;
    if let Some(forecast) = &forecast {
        forecast.verify_lease(&lease)?;
    }
    let mut stdout = report::Capture::new(report::LIMIT)?;
    let mut stderr = report::Capture::new(report::LIMIT)?;
    let out = stdout.writer()?;
    let err = stderr.writer()?;
    let args = crate::frame::worker_args(plan).map_err(report_fault)?;
    let interrupt = Interrupt::catch().map_err(report_fault)?;
    let finished = lease
        .launch_observed(&args, StartWait::For(wait), &interrupt, |cmd| {
            cmd.stdout(out).stderr(err);
        })
        .and_then(|launch| match launch {
            Launch::Started(started) => started
                .wait_observed_with_exit(&interrupt, report::PROVISIONAL_PASS, |_| {})
                .map(Some),
            Launch::Cancelled => Ok(None),
        });
    let kind = pick.kind;
    if interrupt.requested() {
        let when = match &finished {
            Ok(None)
            | Ok(Some(Finished {
                ended: Ended::Cancelled(None),
                ..
            })) => " before the check started",
            _ => "",
        };
        let mut outcome = super::comparison(kind, reference, Some(&pick.base), "")
            .exit(Exit::Interrupted)
            .diagnostics(warnings)
            .diagnostic(Diagnostic::error(
                &code::CANCELLED,
                format!("{} was interrupted{when}", kind.name()),
            ));
        if let Err(fault) = finished {
            outcome = outcome.diagnostic((*fault).note("retirement was not proved"));
        }
        return Ok(Settled {
            report: outcome,
            receipt: Default::default(),
            measured: None,
        });
    }
    let finished = finished?.ok_or_else(|| {
        Diagnostic::error(
            &code::CANCELLED,
            format!("{} was cancelled before it started", kind.name()),
        )
    })?;
    warnings.extend(
        forecast
            .as_ref()
            .and_then(|f| f.settle_memory(&lease, &finished)),
    );
    let exit = worker_exit(kind, &finished).map_err(|mut failure| {
        failure.0.extend_from_slice(&warnings);
        failure
    })?;
    let (printed, receipt) = report::open_provisional(exit, stdout.read()?, stderr.read()?)?;
    let printed = relay(
        pick.kind,
        ctx.json,
        reference,
        &pick.base,
        printed,
        warnings.as_slice(),
    )?;
    let measured = forecast.and_then(|forecast| {
        forecast.observe(&lease, &finished, &receipt, report::PROVISIONAL_PASS)
    });
    Ok(Settled {
        report: Outcome::supervised(printed),
        receipt,
        measured,
    })
}

fn worker_exit(kind: Kind, finished: &Finished) -> Result<u8, Failure> {
    match &finished.ended {
        Ended::Exited(status) if finished.left == 0 => status
            .code()
            .and_then(|n| u8::try_from(n).ok())
            .ok_or_else(|| fault(format!("the {} worker ended with {status}", kind.name()))),
        Ended::Exited(_) => Err(fault(format!(
            "the {} worker left processes that had to be stopped",
            kind.name()
        ))),
        Ended::Cancelled(_) => Err(Diagnostic::error(
            &code::CANCELLED,
            format!("{} was cancelled", kind.name()),
        )
        .into()),
        Ended::NotRun(why) => Err(fault(why)),
        Ended::Retired(why) => Err(Diagnostic::error(&code::FLOOR_BROKEN, why).into()),
    }
}

fn relay(
    kind: Kind,
    json: bool,
    reference: &str,
    base: &str,
    mut printed: Printed,
    warnings: &[Diagnostic],
) -> Result<Printed, Failure> {
    if !json {
        let header = header(kind, reference, base);
        if !printed.stdout.starts_with(&header) {
            return Err(fault(format!(
                "the {} worker supplied no report for the admitted base",
                kind.name()
            )));
        }
        append_text_warnings(&mut printed, warnings)?;
        return Ok(printed);
    }
    let mut doc: serde_json::Value = serde_json::from_str(&printed.stdout).map_err(report_fault)?;
    if doc["command"] != kind.name()
        || doc["base_ref"] != reference
        || doc["base"] != base
        || doc["exit_code"] != printed.exit
        || doc["ok"] != (printed.exit == 0)
        || !printed.stderr.is_empty()
    {
        return Err(fault(format!(
            "the {} worker's report contradicts the admitted base or the exit",
            kind.name()
        )));
    }
    append_json_warnings(&mut doc, &mut printed, warnings)?;
    Ok(printed)
}

pub(super) fn warnings(
    mut outcome: Outcome,
    json: bool,
    warnings: Vec<Diagnostic>,
) -> Result<Outcome, Failure> {
    if warnings.is_empty() {
        return Ok(outcome);
    }
    let Some(printed) = outcome.supervised_output() else {
        return Ok(outcome.diagnostics(warnings));
    };
    if json {
        let mut doc = serde_json::from_str(&printed.stdout).map_err(report_fault)?;
        append_json_warnings(&mut doc, printed, &warnings)?;
    } else {
        append_text_warnings(printed, &warnings)?;
    }
    Ok(outcome)
}

fn append_text_warnings(printed: &mut Printed, warnings: &[Diagnostic]) -> Result<(), Failure> {
    for warning in warnings {
        let text = fastgate_diag::render::text(warning);
        if printed.stderr.len().saturating_add(text.len()) >= report::LIMIT {
            return Err(report::too_large().into());
        }
        printed.stderr.push_str(&text);
    }
    Ok(())
}

fn append_json_warnings(
    doc: &mut serde_json::Value,
    printed: &mut Printed,
    warnings: &[Diagnostic],
) -> Result<(), Failure> {
    if !warnings.is_empty() {
        let diagnostics = doc["diagnostics"]
            .as_array_mut()
            .ok_or_else(|| fault("the native check worker's report has no diagnostics"))?;
        for warning in warnings {
            diagnostics.push(
                serde_json::to_value(fastgate_diag::render::json(warning)).map_err(report_fault)?,
            );
        }
        printed.stdout = crate::frame::emit::bounded_json(doc, report::LIMIT)
            .map_err(|_| report::too_large())?;
    }
    Ok(())
}

fn queue_fault(d: Box<Diagnostic>) -> Failure {
    if d.exit_code() == 3 {
        d.into()
    } else {
        fault(d.cause)
    }
}

fn report_fault(error: impl std::fmt::Display) -> Failure {
    fault(format!(
        "could not relay the native check worker's report: {error}"
    ))
}

fn fault(why: impl Into<String>) -> Failure {
    Diagnostic::error(&code::COMMAND_NOT_RUN, why).into()
}

#[cfg(test)]
mod width_tests {
    use super::*;

    fn unit(tool: Tool, root: &str) -> Unit {
        Unit {
            name: tool.name().into(),
            tool,
            root: root.into(),
            paths: Vec::new(),
            launcher: Vec::new(),
            executable: None,
            version: String::new(),
            project_file: None,
            args: Vec::new(),
        }
    }

    #[test]
    fn nested_typescript_units_use_up_to_four_checkers_from_the_peer_share() {
        let typescript = unit(Tool::Tsc, "web");
        let another = unit(Tool::Tsc, "services");
        let python = unit(Tool::Mypy, "python");
        for (share, checkers) in [(1, 1), (2, 2), (3, 3), (4, 4), (8, 4)] {
            assert_eq!(nested_threads_max([&typescript], share), checkers);
            assert_eq!(
                nested_threads_max([&typescript, &another, &python], share),
                checkers
            );
        }
    }

    #[test]
    fn parallel_native_tools_can_use_the_available_parent_share() {
        for tool in [Tool::Oxlint, Tool::Oxfmt, Tool::Ruff] {
            assert_eq!(nested_threads_max([&unit(tool, "")], 1), u32::MAX);
        }
    }

    #[test]
    fn standalone_serial_checks_ask_for_one_thread() {
        let fmt = unit(Tool::Rustfmt, "");
        let mypy = unit(Tool::Mypy, "");
        let clippy = unit(Tool::Clippy, "");
        assert_eq!(standalone_threads_max([&fmt, &mypy]), 1);
        assert_eq!(standalone_threads_max([&fmt, &clippy]), u32::MAX);
    }
}
