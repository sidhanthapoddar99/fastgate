//! Run the selected checks inside the queue's owned process tree.

mod check;
mod ends;
mod open;
mod recipes;
pub(super) mod report;
mod retained;
mod reuse;
pub(super) mod schedule;
mod unnamed;

use super::super::queue;
use super::probe::Observation;
use super::{Kind, header, history, pick::Pick};
use crate::commands::cache::daily::{AfterAnswer, make_room};
use crate::commands::run::{fault, queue_fault};
use crate::frame::emit::Printed;
use crate::frame::spec::{Ctx, Exit, Failure, Outcome};
use crate::selection::unseen::Seen;
use fastgate_base::RunId;
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_queue::launch::{Interrupt, Role, StartWait, retirement_code};
use fastgate_queue::{Ended, Finished, Queue};
use fastgate_schedule::{Cap, Class, Request, Wait};
use fastgate_workspace::check::{Tool, Unit};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::git::Repo;
pub(super) use report::publish;
use std::collections::BTreeSet;
use std::time::SystemTime;

pub(super) use check::{Borrowed, Checked, Looked, SharedCheck, check};
use reuse::Ground;
pub(in crate::commands) use reuse::Scoped;
pub(super) use reuse::stand;

#[allow(clippy::too_many_arguments)]
pub(super) fn run(
    ctx: &Ctx<'_>,
    reference: &str,
    loaded: &Loaded,
    repo: &Repo,
    pick: &Pick,
    observed: &Observation,
    binding: &str,
) -> Result<Outcome, Failure> {
    let home = fastgate_store::Home::open(&fastgate_store::locate()?)?;
    let project = crate::runview::project_id_with(loaded, || Ok(repo.common_dir()?))?;
    let mut queue = queue::open_for(&home, &loaded.reserve)?;
    let warnings = home.warnings().to_vec();
    let mut records = Vec::new();
    if ctx.run_worker.is_none() {
        AfterAnswer::leave(ctx, loaded, &[], (&home, &project), None);
        records.extend(crate::commands::cache::record_limit(
            &home, &project, loaded,
        ));
    }
    match queue.enclosing_for_run(ctx.run_worker.is_some())? {
        Some(lease) => {
            lease.verify_scope(project.as_str(), &repo.top)?;
            let drawn = ctx.run_worker.as_ref().map(crate::frame::WorkerPlan::drawn);
            let own = RunId::generate();
            let nested = ctx.run_worker.is_none();
            let scope = Scoped {
                run: lease.run(),
                command: if nested { &own } else { lease.run() },
                lease: Some(&lease),
                home: &home,
                project: &project,
                drawn: &drawn.unwrap_or_default(),
                tells: None,
            };
            if nested {
                scope.open_ends().end_at_stop();
            }
            let looked = check(
                ctx.json,
                reference,
                loaded,
                repo,
                pick,
                observed,
                scope,
                &check::Borrowed::default(),
            )?;
            let Looked::Done(checked) = looked else {
                return Err(fault("a check under a grant left units to run"));
            };
            Ok(checked
                .outcome
                .diagnostics(loaded.warnings.iter().cloned())
                .diagnostics(warnings))
        }
        None if ctx.run_worker.is_some() => Err(fault(format!(
            "the {} worker has no verified lease",
            pick.kind.name()
        ))),
        None => {
            let run = RunId::generate();
            let scope = Scoped {
                run: &run,
                command: &run,
                lease: None,
                home: &home,
                project: &project,
                drawn: &BTreeSet::new(),
                tells: None,
            };
            let mut drawn = BTreeSet::new();
            if queue.child_memory_budget().is_none() {
                match look(ctx, reference, (loaded, repo, pick), observed, scope)? {
                    Ok(outcome) => {
                        return Ok(outcome
                            .diagnostics(loaded.warnings.iter().cloned())
                            .diagnostics(warnings)
                            .diagnostics(records));
                    }
                    Err(sampled) => drawn = sampled,
                }
            }
            let jobs = pick.jobs(loaded);
            let has_clippy = jobs.iter().any(|job| job.unit.tool == Tool::Clippy);
            let planned = if has_clippy {
                Kind::Typecheck
            } else {
                pick.kind
            };
            let initial = planned.initial_memory();
            let estimate = if queue.child_memory_budget().is_none() {
                queue.fixture_memory("FG_TEST_NATIVE_MEMORY_MIB", initial)
            } else {
                initial
            };
            let memory = queue.cold_memory_for_run(estimate)?;
            let units = || jobs.iter().map(|job| job.unit);
            let threads_max = queue.child_thread_share().map_or_else(
                || standalone_threads_max(units()),
                |share| nested_threads_max(units(), share),
            );
            let mut request = Request {
                run: run.clone(),
                project: project.as_str().to_owned(),
                worktree: repo.top.clone(),
                target: pick.kind.name().to_owned(),
                class: Class::Edit,
                cap: Cap::default(),
                expected_ms: None,
                pace: None,
                builds: None,
                checkout_cap: Cap::default(),
                ask: fastgate_schedule::Ask::resources(threads_max, memory),
            };
            let wait = jobs
                .iter()
                .map(|job| job.limit)
                .min()
                .unwrap_or(fastgate_workspace::config::DEFAULT_TIMEOUT);
            make_room(ctx, (&queue, &repo.top), &mut records)?;
            let forecast = history::Forecast::load(&queue, &mut request, loaded, pick)?;
            let resources = Resources {
                request,
                forecast,
                wait,
            };
            let began = SystemTime::now();
            let settled = start(
                ctx,
                reference,
                pick,
                &queue,
                resources,
                (binding, drawn, &observed.seen),
            );
            let exit = settled.as_ref().map(|done| done.report.exit_code(ctx.json));
            if !matches!(exit, Ok(0)) {
                let left = scope.open_ends().left(matches!(exit, Ok(130)));
                let lost = left.leaves.iter().map(String::as_str).collect();
                let lost = (&lost, began);
                let (said, ended) = Ground::failed(loaded, &jobs, observed, scope, repo, lost);
                records.extend(said);
                if ended {
                    left.settled();
                }
            }
            let Settled {
                report,
                receipt,
                measured,
            } = settled?;
            observed
                .receipts
                .add(receipt.live)
                .map_err(|_| super::probe::drift("native check receipts could not be combined"))?;
            observed.fresh_work.set(receipt.fresh_work);
            observed.confirmed.set(true);
            observed.history.replace(measured);
            // The worker names the others itself.
            Ok(report.diagnostics(records))
        }
    }
}

/// The check's report when stored passes answer every unit and nothing is wrong, before it asks the
/// queue for anything. Every other outcome is left to the worker: this look can say that the check
/// passed or nothing at all. It then returns the units it drew for a verification sample.
fn look(
    ctx: &Ctx<'_>,
    reference: &str,
    (loaded, repo, pick): (&Loaded, &Repo, &Pick),
    observed: &Observation,
    scope: Scoped<'_>,
) -> Result<Result<Outcome, BTreeSet<String>>, Failure> {
    let borrowed = check::Borrowed::default();
    let looked = check(
        ctx.json, reference, loaded, repo, pick, observed, scope, &borrowed,
    )?;
    Ok(match looked {
        Looked::Done(checked) if checked.outcome.exit_code(ctx.json) == 0 => Ok(checked.outcome),
        Looked::Done(_) => Err(BTreeSet::new()),
        Looked::Left(sampled) => Err(sampled),
    })
}

fn standalone_threads_max<'a>(units: impl IntoIterator<Item = &'a Unit>) -> u32 {
    if units.into_iter().all(|unit| unit.tool == Tool::Mypy) {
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
            Tool::Tsc | Tool::BunCheck | Tool::Ty => share.clamp(1, 4),
            Tool::Mypy => 1,
            // These tools can use additional threads for file work.
            Tool::Oxlint | Tool::Oxfmt | Tool::Ruff | Tool::Clippy | Tool::Rustfmt => {
                return u32::MAX;
            }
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
    (binding, drawn, seen): (&str, BTreeSet<String>, &Option<Seen>),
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
    let mut stdout = report::Capture::new(report::LIMIT)?;
    let mut stderr = report::Capture::new(report::LIMIT)?;
    let out = stdout.writer()?;
    let err = stderr.writer()?;
    let plan = crate::frame::WorkerPlan::Native {
        binding: binding.to_owned(),
        drawn,
        seen: seen.clone(),
    };
    let worker = crate::frame::worker_args(&lease, &plan, None).map_err(report_fault)?;
    let interrupt = Interrupt::catch().map_err(report_fault)?;
    let finished = lease.run_to_end(
        &worker.words,
        StartWait::For(wait),
        (Role::Command, &interrupt),
        |cmd| {
            cmd.stdout(out).stderr(err);
        },
        |_| |_: &std::path::Path| {},
    );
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
    let exit = worker_exit(kind, &finished.ended, finished.left).map_err(|mut failure| {
        failure.0.extend_from_slice(&warnings);
        failure
    })?;
    warnings.extend(finished.warnings(report::PROVISIONAL_PASS));
    let said = stderr.read()?;
    let (printed, receipt) = stdout
        .read()
        .and_then(|report| report::open_provisional(exit, report, said.clone()))
        .and_then(|(printed, receipt)| {
            let printed = relay(kind, ctx.json, reference, &pick.base, printed, &warnings)?;
            Ok((printed, receipt))
        })
        .map_err(|failure| report::with_stderr(failure, &said))?;
    let measured = forecast.and_then(|forecast| {
        forecast.observe(&lease, &finished, &receipt, report::PROVISIONAL_PASS)
    });
    Ok(Settled {
        report: Outcome::supervised(printed),
        receipt,
        measured,
    })
}

fn worker_exit(kind: Kind, ended: &Ended, left: usize) -> Result<u8, Failure> {
    match ended {
        Ended::Exited(status) if left == 0 => status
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
        Ended::Retired(why) => Err(Diagnostic::error(retirement_code(why), why).into()),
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
    let wrong: Vec<String> = [
        ("command", kind.name().into()),
        ("base_ref", reference.into()),
        ("base", base.into()),
        ("exit_code", printed.exit.into()),
        ("ok", (printed.exit == 0).into()),
    ]
    .iter()
    .filter(|(field, admitted): &&(&str, serde_json::Value)| doc[*field] != *admitted)
    .map(|(field, admitted)| format!("`{field}` is {}, not {admitted}", doc[*field]))
    .collect();
    // What the worker wrote to stderr is no part of the report, so it goes on to this stderr: it can
    // be about another run, such as a leftover that could not be swept.
    if !wrong.is_empty() {
        return Err(fault(format!(
            "the {} worker's report does not fit the admitted check: {}",
            kind.name(),
            wrong.join("; ")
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
        let text = crate::frame::render::text(warning);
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
                serde_json::to_value(crate::frame::render::json(warning)).map_err(report_fault)?,
            );
        }
        printed.stdout = crate::frame::emit::bounded_json(doc, report::LIMIT)
            .map_err(|_| report::too_large())?;
    }
    Ok(())
}

fn report_fault(error: impl std::fmt::Display) -> Failure {
    fault(format!(
        "could not relay the native check worker's report: {error}"
    ))
}

#[cfg(test)]
mod relay_tests;

#[cfg(test)]
mod width_tests {
    use super::*;

    #[test]
    fn a_kill_at_the_memory_budget_is_named_as_one() {
        let killed = Ended::Retired("memory budget exceeded: 3 GiB over 1 GiB".into());
        let failure = worker_exit(Kind::Lint, &killed, 0).expect_err("no verdict");
        assert_eq!(failure.0[0].code.id, code::MEMORY_BUDGET_KILLED.id);
    }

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
            clippy: Default::default(),
            incremental: false,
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
        for tool in [Tool::Oxlint, Tool::Oxfmt, Tool::Ruff, Tool::Rustfmt] {
            assert_eq!(nested_threads_max([&unit(tool, "")], 1), u32::MAX);
        }
    }

    #[test]
    fn standalone_serial_checks_ask_for_one_thread() {
        let mypy = unit(Tool::Mypy, "");
        let fmt = unit(Tool::Rustfmt, "");
        assert_eq!(standalone_threads_max([&mypy, &mypy]), 1);
        assert_eq!(standalone_threads_max([&mypy, &fmt]), u32::MAX);
    }
}
