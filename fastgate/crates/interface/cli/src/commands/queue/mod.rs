//! `fastgate queue`: what runs and what waits on the machine, across every project; why a run
//! waits. Cancel a run or use `exec` to run a command under a lease.

pub(super) mod capture;
mod docs;
mod exec;
pub(crate) mod project;
pub(super) mod show;
mod steer;

use crate::frame::spec::{Ctx, Failure, Group, Outcome, Spec};
use clap::{Arg, ArgAction, ArgMatches, Command};
use fastgate_diag::{Diagnostic, codes::cli as cli_code};
use fastgate_queue::{Queue, Store};
use fastgate_schedule::Limits;
use fastgate_store::{Area, Home};
use fastgate_workspace::config::{
    build::reserve::AdmissionReserve,
    global::{IdleCores, RunPriority},
};

pub(crate) const SPEC: Spec = Spec {
    name: "queue",
    group: Group::Results,
    project: crate::frame::spec::Project::Anywhere,
    command,
    run,
    docs: &[docs::QUEUE, docs::WHY, docs::CANCEL, docs::EXEC],
    env: docs::ENV,
};

fn command() -> Command {
    Command::new("queue")
        .about("Show what runs or waits on this machine, and cancel runs")
        .long_about(
            "Every fastgate run on the machine, from every project and worktree, takes a lease \
             on threads and memory before it builds or tests, and waits its turn while the \
             machine is full. New work is refused while a known output disk is below its floor. \
             Each user account has one queue, whatever home its runs use. Alone, \
             `queue` lists what runs and what waits. Reads only.",
        )
        .subcommand(
            Command::new("why")
                .about("Say what a waiting run waits for, and behind which runs")
                .arg(run_arg(
                    false,
                    "The run to explain [default: every waiting run]",
                )),
        )
        .subcommand(cancel_command())
        .subcommand(exec::command())
}

fn run_arg(required: bool, help: &'static str) -> Arg {
    Arg::new("run")
        .value_name("RUN")
        .required(required)
        .help(help)
}

fn cancel_command() -> Command {
    Command::new("cancel")
        .about("End a waiting or running run, or every run of a project")
        .arg(run_arg(false, "The run's ID, as `fastgate queue` lists it"))
        .arg(
            Arg::new("project")
                .long("project")
                .value_name("ID")
                .conflicts_with("run")
                .required_unless_present("run")
                .action(ArgAction::Set)
                .help("A project ID instead of a run: every run of the project"),
        )
}

fn run(ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    match m.subcommand() {
        None => show::list(),
        Some(("why", sub)) => show::why(sub),
        Some(("cancel", sub)) => steer::cancel(sub),
        Some(("exec", sub)) => exec::run(ctx, sub),
        Some((other, _)) => Err(Diagnostic::error(
            &cli_code::INTERNAL,
            format!("`fastgate queue` has no subcommand `{other}`"),
        )
        .into()),
    }
}

/// For a command that only reads: the user's queue with the home's global config's limits, or
/// `None` with the limits alone when there is no queue yet, and the warnings. Nothing is created.
type Observed = (
    Option<Queue>,
    Limits,
    Vec<Diagnostic>,
    serde_json::Value,
    fastgate_workspace::config::global::RamSection,
);
fn observe() -> Result<Observed, Failure> {
    let located = fastgate_store::locate()?;
    let home = Home::existing(&located)?;
    let root = home.as_ref().map_or(located.path.as_path(), Home::root);
    let global = fastgate_workspace::config::load_global(root).map_err(Failure)?;
    let limits = limits(&global.global.reserve)?;
    let queue = Store::existing(&Area::Queue.path(root))?.map(|s| Queue::new(s, limits));
    Ok((
        queue,
        limits,
        global.warnings,
        crate::runview::output::reserve(&global.global.reserve),
        global.global.ram,
    ))
}

/// The home, opened, and the queue in it with the global config's limits, and the warnings both
/// raised.
fn open(sets: &[String]) -> Result<(Home, Queue, Vec<Diagnostic>), Failure> {
    let located = fastgate_store::locate()?;
    let home = Home::open(&located)?;
    let global = fastgate_workspace::config::load_global(home.root()).map_err(Failure)?;
    let reserve = AdmissionReserve::for_queue(global.global.reserve, sets).map_err(Failure)?;
    let queue = open_for(&home, &reserve)?;
    let mut warnings = home.warnings().to_vec();
    warnings.extend(global.warnings);
    Ok((home, queue, warnings))
}

/// Opens the queue for a caller that already opened its selected home.
pub(super) fn open_for(home: &Home, reserve: &AdmissionReserve) -> Result<Queue, Failure> {
    let mut queue = Queue::new(
        Store::open(home)?,
        limits(reserve.machine.as_ref().unwrap_or(&reserve.effective))?,
    );
    queue.store.follow_reserve(current_limits);
    if reserve.machine.is_some() {
        queue.override_reserve(limits(&reserve.effective)?);
    }
    queue.low = reserve.effective.priority.value == RunPriority::Low;
    queue.save_build = fastgate_lang_rust::builds::incremental::SAVE;
    queue.reclaim_services = Some((home.clone(), super::resources::recovery::for_admission));
    queue.taken = Some((home.clone(), super::cache::daily::taken::of_disks));
    queue.disk_paths.extend([
        home.root().to_path_buf(),
        Area::Cache.path(home.root()),
        Area::Runs.path(home.root()),
        Area::Logs.path(home.root()),
    ]);
    Ok(queue)
}

fn current_limits(home: &std::path::Path) -> fastgate_diag::Result<Limits> {
    let loaded = fastgate_workspace::config::load_global(home)
        .map_err(|faults| Box::new(faults.into_iter().next().expect("invalid config")))?;
    limits(&loaded.global.reserve)
}

/// The queue's limits from the global config's `[reserve]`.
pub(crate) fn limits(
    reserve: &fastgate_workspace::config::global::Reserve,
) -> fastgate_diag::Result<Limits> {
    limits_on(reserve, fastgate_base::starter::in_ci())
}

/// [`limits`] on a machine that is a CI server, or is none.
pub(crate) fn limits_on(
    reserve: &fastgate_workspace::config::global::Reserve,
    ci: bool,
) -> fastgate_diag::Result<Limits> {
    let parsed = reserve.limits_for(ci)?;
    Ok(Limits::new(
        parsed.cpu,
        parsed.memory,
        parsed.memory_floor,
        parsed.disk_floor,
        parsed.starve_after,
    )
    .lending(reserve.idle_cores.value == IdleCores::Lend))
}

/// The RAM cache limit the global config's `[ram]` sets on a machine with `memory_total` bytes.
pub(crate) fn ram_budget(
    ram: &fastgate_workspace::config::global::RamSection,
    memory_total: impl FnOnce() -> fastgate_diag::Result<u64>,
) -> Result<fastgate_queue::builds::Budget, String> {
    let bytes = ram.budget_bytes(memory_total).map_err(|d| d.cause)?;
    Ok(fastgate_queue::builds::Budget::from_bytes(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_reserve_gives_the_queue_s_test_defaults() {
        let mut expected = Limits::test_defaults();
        if fastgate_base::starter::in_ci() {
            expected.reserve_cpu = fastgate_base::amount::Amount::Percent(0);
            expected.reserve_memory = Some(fastgate_base::amount::Amount::Percent(0));
        }
        assert_eq!(limits(&Default::default()).unwrap(), expected);
    }
}
