//! `fastgate queue`: what runs and what waits on the machine, across every project; why a run
//! waits; holds, releases and cancels; and `exec`, which runs a command under a lease.

pub(super) mod capture;
mod docs;
mod exec;
pub(crate) mod output_view;
pub(super) mod project;
pub(super) mod show;
mod steer;

use crate::frame::spec::{Ctx, Failure, Group, Outcome, Spec};
use clap::{Arg, ArgAction, ArgMatches, Command};
use fastgate_diag::{Diagnostic, codes::cli as cli_code};
use fastgate_home::{Area, Home};
use fastgate_queue::{Limits, Queue, Store};

pub const SPEC: Spec = Spec {
    name: "queue",
    group: Group::Results,
    command,
    run,
    docs: &[
        docs::QUEUE,
        docs::WHY,
        docs::HOLD,
        docs::RELEASE,
        docs::CANCEL,
        docs::EXEC,
    ],
    env: docs::ENV,
};

fn command() -> Command {
    Command::new("queue")
        .about("What runs and waits on this machine, across projects; why; hold, release, cancel")
        .long_about(
            "Every fastgate run on the machine, from every project and worktree, takes a lease \
             on threads and memory before it builds or tests, and waits its turn while the \
             machine is full. New work also waits while a known output disk is below its floor. \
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
        .subcommand(steer_command(
            "hold",
            "Keep a waiting run, or every run of a project, from starting",
        ))
        .subcommand(steer_command(
            "release",
            "Let a held run, or a held project's runs, start again",
        ))
        .subcommand(steer_command(
            "cancel",
            "End a waiting or running run, or every run of a project",
        ))
        .subcommand(exec::command())
}

fn run_arg(required: bool, help: &'static str) -> Arg {
    Arg::new("run")
        .value_name("RUN")
        .required(required)
        .help(help)
}

fn steer_command(name: &'static str, about: &'static str) -> Command {
    Command::new(name)
        .about(about)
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
        Some(("hold", sub)) => steer::hold(sub),
        Some(("release", sub)) => steer::release(sub),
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
    let located = fastgate_home::locate()?;
    let home = Home::existing(&located)?;
    let root = home.as_ref().map_or(located.path.as_path(), Home::root);
    let global = fastgate_config::load_global(root).map_err(Failure)?;
    let limits = Limits::from_config(&global.global.reserve)?;
    let queue = Store::existing(&Area::Queue.path(root))?.map(|s| Queue::new(s, limits));
    Ok((queue, limits, global.warnings))
}

/// The home, opened, and the queue in it with the global config's limits, and the warnings both
/// raised.
fn open() -> Result<(Home, Queue, Vec<Diagnostic>), Failure> {
    let located = fastgate_home::locate()?;
    let home = Home::open(&located)?;
    let (queue, global) = open_for(&home)?;
    let mut warnings = home.warnings().to_vec();
    warnings.extend(global);
    Ok((home, queue, warnings))
}

/// Peek at the queue before testing a saved pass. Borrowed jobs use the usual lease checks.
pub(super) fn read_outer(home: &Home) -> Result<Option<(Queue, Vec<Diagnostic>)>, Failure> {
    let Some(store) = Store::existing(&home.path(Area::Queue))? else {
        return Ok(None);
    };
    let global = fastgate_config::load_global(home.root()).map_err(Failure)?;
    let limits = Limits::from_config(&global.global.reserve)?;
    let queue = Queue::new(store, limits);
    Ok(queue.read_only_outer()?.then_some((queue, global.warnings)))
}

/// Opens the queue for a caller that already opened its selected home.
pub(super) fn open_for(home: &Home) -> Result<(Queue, Vec<Diagnostic>), Failure> {
    let global = fastgate_config::load_global(home.root()).map_err(Failure)?;
    let limits = Limits::from_config(&global.global.reserve)?;
    let mut queue = Queue::new(Store::open(home)?, limits);
    queue.disk_paths.extend([
        home.root().to_path_buf(),
        Area::Cache.path(home.root()),
        Area::Runs.path(home.root()),
    ]);
    Ok((queue, global.warnings))
}

/// Private fixtures can give their small workload a cold estimate of its own.
pub(super) fn fixture_memory(queue: &Queue, setting: &str, default: u64) -> u64 {
    if !matches!(queue.probe, fastgate_queue::Probe::Fixed(_)) {
        return default;
    }
    std::env::var(setting)
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .and_then(|mib| mib.checked_mul(1 << 20))
        .filter(|bytes| *bytes >= 256 << 20)
        .unwrap_or(default)
}
