//! Select the run, start its logs, then either hand off to the queue or run here.

mod open;
mod report;
mod role;

use super::{
    Checkout, Prepared, Stream, filter_of, head_of, last_save, log_flag, machine, max_output,
    new_run_id, prepare_stream, refuse_write_cap, rerun_of, reuse,
};
use crate::commands::cache::daily::AfterAnswer;
use crate::frame::WorkerPlan;
use crate::frame::spec::{Ctx, Failure, Outcome};
use crate::runview::{self, Picked};
use clap::ArgMatches;
use fastgate_exec::process::guard::Guard;
use fastgate_run::contract::Filter;
use fastgate_run::session;
use fastgate_run::verdict_cache::Answered;
use fastgate_store::{Home, ProjectId, logs::Activity};
use fastgate_workspace::config::Loaded;
use role::Role;
use std::collections::BTreeSet;
use std::ops::ControlFlow;
use std::time::SystemTime;

pub(super) fn execute(
    ctx: &Ctx,
    args: &ArgMatches,
    (guard, loaded): &Prepared,
    worker_command: Option<&[std::ffi::OsString]>,
) -> Result<Outcome, Failure> {
    let write_cap = args.get_one::<u64>("write-cap").copied();
    if write_cap.is_some() {
        refuse_write_cap(*guard)?;
    }
    let checkout = Checkout::new(&loaded.root);
    let mut selected = select(ctx, args, loaded, &checkout)?;
    let begun = begin(ctx, args, loaded, &checkout, &selected)?;
    let selection = selected.picked.targets.clone();
    // Keep the full selection for reporting when the starter settled some targets.
    let answered = selected.role.plan().map(WorkerPlan::answered);
    if let Some(answered) = &answered {
        selected.picked.targets = answered.left(&selection);
    }
    let (tracked, nothing) = (selected.tracked.take(), selected.nothing.take());
    let plan = Plan {
        ctx,
        args,
        guard: *guard,
        home: &begun.home,
        role: selected.role,
        max_output: selected.max_output,
        work: selected.work(
            loaded,
            &checkout,
            &begun,
            &selection,
            answered.as_ref(),
            (args, write_cap, worker_command),
        ),
    };
    match plan.open_machine(nothing, tracked)? {
        ControlFlow::Break(outcome) => Ok(outcome),
        ControlFlow::Continue(ready) => plan.start(ready),
    }
}

struct Selected<'a> {
    picked: Picked,
    role: Role<'a>,
    tracked: Option<Vec<String>>,
    filter: Option<Filter>,
    rerun: String,
    fail_fast: bool,
    max_output: usize,
    nothing: Option<runview::EmptyPlan>,
}

fn select<'a>(
    ctx: &'a Ctx,
    args: &ArgMatches,
    loaded: &Loaded,
    checkout: &Checkout,
) -> Result<Selected<'a>, Failure> {
    runview::keep_cargo_answers(loaded, || Ok(checkout.repo()?.common_dir()?));
    let sight = WorkerPlan::sight(ctx.run_worker.as_ref());
    let mut picked = runview::pick(loaded, checkout, args, sight)?;
    let tracked = picked.tracked.take();
    let filter = filter_of(args);
    if filter.is_some() {
        // An explicit case can live outside the default affected crate or test executable.
        picked.rust_scopes.clear();
        picked.only_go_source = false;
    }
    let role = Role::select(
        ctx.run_worker.as_ref(),
        &mut picked.targets,
        &mut picked.warnings,
    )?;
    let nothing = if filter.is_some() && picked.targets.is_empty() {
        Some(runview::EmptyPlan::NoTargets)
    } else {
        runview::empty_tests(&picked, loaded)
    };
    Ok(Selected {
        role,
        tracked,
        filter,
        rerun: rerun_of(args),
        fail_fast: !args.get_flag("no-fail-fast") && loaded.config.fail_fast,
        max_output: max_output(args),
        nothing,
        picked,
    })
}

/// Keep the log activity alive until the lease and the report folders are dropped.
struct Begun {
    _logs: Activity,
    home: Home,
    project: ProjectId,
    started: SystemTime,
    fresh_id: String,
    commit: Option<String>,
}

fn begin(
    ctx: &Ctx,
    args: &ArgMatches,
    loaded: &Loaded,
    checkout: &Checkout,
    selected: &Selected<'_>,
) -> Result<Begun, Failure> {
    let project = {
        let _span = fastgate_base::trace::span("change_detection");
        runview::project_id_with(loaded, || Ok(checkout.repo()?.common_dir()?))?
    };
    let home = Home::open(&fastgate_store::locate()?)?;
    // Before the commit is read, so an edit after it counts as one during the run.
    let started = SystemTime::now();
    let commit = {
        let _span = fastgate_base::trace::span("change_detection");
        // The coordinator names the commit for every target worker.
        selected
            .role
            .job()
            .is_none()
            .then(|| head_of(checkout))
            .flatten()
    };
    origin(
        ctx,
        loaded,
        checkout,
        selected,
        (&home, &project, commit.as_deref()),
    );
    // The history knows the run by now, so a refused one keeps the words it was asked with.
    if matches!(selected.role, Role::Starter)
        && let Some(filter) = selected.filter.as_ref()
        && !selected.picked.targets.is_empty()
    {
        refuse_unselected_filter(loaded, &selected.picked.targets, filter)?;
    }
    let (logs, fresh_id) = setup(ctx, args, loaded, (&home, &project, started), selected)?;
    Ok(Begun {
        _logs: logs,
        home,
        project,
        started,
        fresh_id,
        commit,
    })
}

fn origin(
    ctx: &Ctx,
    loaded: &Loaded,
    checkout: &Checkout,
    selected: &Selected<'_>,
    (home, project, commit): (&Home, &ProjectId, Option<&str>),
) {
    if let Some(live) = ctx.live {
        let filter = selected.filter.as_ref();
        live.origin(runview::costs::Origin {
            home: home.clone(),
            project: project.clone(),
            root: loaded.root.clone(),
            commit: commit.map(str::to_owned),
            filter: filter
                .map(|filter| session::kept_filter(&loaded.config, filter).shown(str::to_owned)),
            args: runview::costs::own_args("run", session::run_redactor(&loaded.config, filter)),
            grant_bytes: None,
            grant_threads: None,
            threads_maximum: None,
            widths: None,
            picked: selected.picked.targets.clone(),
            wide: selected.picked.wide.clone(),
            leaves: runview::costs::leaves(&loaded.config, &selected.picked, filter),
            ended: Default::default(),
            saved: last_save(ctx, checkout),
        });
    }
}

fn setup(
    ctx: &Ctx,
    args: &ArgMatches,
    loaded: &Loaded,
    (home, project, started): (&Home, &ProjectId, SystemTime),
    selected: &Selected<'_>,
) -> Result<(Activity, String), Failure> {
    let _setup = fastgate_base::trace::span("run_setup");
    let picked = &selected.picked;
    if !selected.role.is_worker() {
        let worktree = runview::canonical_worktree(&loaded.root)?;
        let advice = crate::commands::insights::asked(ctx, loaded);
        AfterAnswer::leave(ctx, loaded, &picked.targets, (home, project), advice);
        fastgate_store::logs::started::Started::now("run").keep(home, project, &worktree);
    }
    let logs = runview::managed_logs(loaded, home, log_flag(args))?;
    let run_id = new_run_id(started);
    prepare_stream(
        ctx,
        Stream {
            loaded,
            home,
            project,
            run_id: &run_id,
            picked,
            filter: selected.filter.as_ref(),
            log: log_flag(args),
        },
    );
    Ok((logs, run_id))
}

struct Plan<'a> {
    ctx: &'a Ctx<'a>,
    args: &'a ArgMatches,
    home: &'a Home,
    role: Role<'a>,
    guard: Guard,
    max_output: usize,
    work: machine::Work<'a>,
}

impl Selected<'_> {
    fn work<'a>(
        &'a self,
        loaded: &'a Loaded,
        checkout: &'a Checkout,
        begun: &'a Begun,
        selection: &'a [String],
        answered: Option<&'a Answered>,
        (args, write_cap, worker_command): (
            &'a ArgMatches,
            Option<u64>,
            Option<&'a [std::ffi::OsString]>,
        ),
    ) -> machine::Work<'a> {
        machine::Work {
            loaded,
            project: &begun.project,
            picked: &self.picked,
            selection,
            answered,
            filter: self.filter.as_ref(),
            run_id: &begun.fresh_id,
            started: begun.started,
            commit: begun.commit.as_deref(),
            rerun: &self.rerun,
            fail_fast: self.fail_fast,
            explain_cache: args.get_flag("why"),
            worker_command,
            write_cap,
            checkout,
            args: Some(args),
            reuse: reuse::asked(args, &loaded.config).then_some(args),
            answers_always: false,
            audit: reuse::audit(args).is_some(),
        }
    }
}

/// Refuses a filter up front when no selected leaf can take it, before queuing or running recipes.
fn refuse_unselected_filter(
    loaded: &Loaded,
    targets: &[String],
    filter: &Filter,
) -> Result<(), Failure> {
    let leaves: Vec<_> = targets
        .iter()
        .flat_map(|name| loaded.config.graph.leaves(name).into_iter().flatten())
        .collect();
    if leaves.is_empty()
        || leaves
            .iter()
            .any(|leaf| session::resource_order::selected(loaded, &leaf.id, Some(filter)))
    {
        return Ok(());
    }
    let shown = session::kept_filter(&loaded.config, filter).shown(|text| format!("`{text}`"));
    let names: BTreeSet<_> = leaves.iter().map(|leaf| leaf.id.run_name()).collect();
    let names = listed_checks(names);
    let all_commands = leaves.iter().all(|leaf| {
        matches!(
            loaded.config.runs[leaf.id.run_name()].kind,
            fastgate_workspace::config::RunKind::Command { .. }
        )
    });
    let way_out = if all_commands {
        "these checks run as one command each, so leave the filter out or name a check"
    } else {
        "no part matches the requested case, so leave the filter out or name a part's case"
    };
    Err(fastgate_diag::Diagnostic::error(
        &fastgate_diag::codes::run::FILTER_MATCHES_NOTHING,
        format!("{shown} matches none of {names}; {way_out}"),
    )
    .into())
}

fn listed_checks<'a>(names: impl IntoIterator<Item = &'a str>) -> String {
    let mut all = names.into_iter();
    let head: Vec<String> = all
        .by_ref()
        .take(5)
        .map(|name| format!("`{name}`"))
        .collect();
    let rest = all.count();
    let mut text = head.join(", ");
    if rest > 0 {
        text.push_str(&format!(" and {rest} more"));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::listed_checks;

    #[test]
    fn listed_checks_caps_at_five_names() {
        assert_eq!(listed_checks(["a", "b"]), "`a`, `b`");
        assert_eq!(
            listed_checks(["a", "b", "c", "d", "e"]),
            "`a`, `b`, `c`, `d`, `e`"
        );
        assert_eq!(
            listed_checks(["a", "b", "c", "d", "e", "f", "g"]),
            "`a`, `b`, `c`, `d`, `e` and 2 more"
        );
    }
}
