//! `fastgate queue`: what runs and what waits on the machine, across every project; why a run
//! waits. Cancel a run or use `exec` to run a command under a lease.

#[cfg(target_os = "linux")]
pub(super) mod capture;
mod docs;
mod exec;
pub(super) mod project;
pub(super) mod show;
mod steer;

use crate::frame::spec::{Ctx, Failure, Group, Outcome, Spec};
use clap::{Arg, ArgAction, ArgMatches, Command};
use fastgate_diag::{Diagnostic, codes::cli as cli_code};
use fastgate_queue::{Queue, Store};
use fastgate_schedule::Limits;
use fastgate_store::{Area, Home};

/// A dead coordinator can leave a guarded worker on its lease. Check the same ledger used
/// for admission before retiring any process-owned folder whose creator has already exited.
#[cfg(target_os = "linux")]
pub(crate) fn project_idle(path: &std::path::Path, project: &str) -> bool {
    let Ok(store) = Store::existing(path) else {
        return false;
    };
    let Some(store) = store else { return true };
    store.scan().is_ok_and(|scan| {
        scan.damaged.is_empty()
            && !scan
                .leases
                .iter()
                .any(|lease| lease.lease.ticket.who.project == project)
            && !scan
                .tickets
                .iter()
                .chain(&scan.stalled)
                .any(|ticket| ticket.who.project == project)
    })
}

/// Only Linux retires run folders, so this answer is never read; it says the queue is busy,
/// because it cannot be checked.
#[cfg(not(target_os = "linux"))]
pub(crate) fn project_idle(_: &std::path::Path, _: &str) -> bool {
    false
}

pub(crate) const SPEC: Spec = Spec {
    name: "queue",
    group: Group::Results,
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
             One home is one \
             queue: every run on the machine must use the same home, on a local disk. Alone, \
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
fn observe() -> Result<(Option<Queue>, Limits, Vec<Diagnostic>), Failure> {
    let located = fastgate_store::locate()?;
    let home = Home::existing(&located)?;
    let root = home.as_ref().map_or(located.path.as_path(), Home::root);
    let global = fastgate_workspace::config::load_global(root).map_err(Failure)?;
    let limits = limits(&global.global.reserve)?;
    let queue = Store::existing(&Area::Queue.path(root))?.map(|s| Queue::new(s, limits));
    Ok((queue, limits, global.warnings))
}

/// The home, opened, and the queue in it with the global config's limits, and the warnings both
/// raised.
fn open() -> Result<(Home, Queue, Vec<Diagnostic>), Failure> {
    let located = fastgate_store::locate()?;
    let home = Home::open(&located)?;
    let (queue, global) = open_for(&home)?;
    let mut warnings = home.warnings().to_vec();
    warnings.extend(global);
    Ok((home, queue, warnings))
}

/// Opens the queue for a caller that already opened its selected home.
pub(super) fn open_for(home: &Home) -> Result<(Queue, Vec<Diagnostic>), Failure> {
    let global = fastgate_workspace::config::load_global(home.root()).map_err(Failure)?;
    let limits = limits(&global.global.reserve)?;
    let mut queue = Queue::new(Store::open(home)?, limits);
    queue.disk_paths.extend([
        home.root().to_path_buf(),
        Area::Cache.path(home.root()),
        Area::Runs.path(home.root()),
        Area::Logs.path(home.root()),
    ]);
    Ok((queue, global.warnings))
}

/// The queue's limits from the global config's `[reserve]`.
pub(crate) fn limits(
    reserve: &fastgate_workspace::config::global::Reserve,
) -> fastgate_diag::Result<Limits> {
    let parsed = reserve.limits()?;
    Ok(Limits::new(
        parsed.cpu,
        parsed.memory,
        parsed.memory_floor,
        parsed.disk_floor,
        parsed.starve_after,
    ))
}

/// The RAM build budget the global config's `[builds]` sets on a machine with `memory_total` bytes.
#[cfg(target_os = "linux")]
pub(crate) fn ram_budget(
    builds: &fastgate_workspace::config::global::Builds,
    memory_total: u64,
) -> Result<fastgate_queue::builds::Budget, String> {
    let bytes = builds.budget_bytes(memory_total).map_err(|d| d.cause)?;
    Ok(fastgate_queue::builds::Budget::from_bytes(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_reserve_gives_the_queue_s_test_defaults() {
        assert_eq!(
            limits(&Default::default()).expect("defaults parse"),
            Limits::test_defaults()
        );
    }
}
