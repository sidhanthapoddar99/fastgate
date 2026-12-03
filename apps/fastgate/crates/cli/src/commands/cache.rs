//! Inspect and maintain this fastgate home's reusable results and run artifacts.

mod activity;
mod enable;
mod inspect;

pub(crate) use activity::Activity;

use super::load_args::{CONFIG_VARS, HOME_VAR, config_file_arg};
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use clap::{Arg, ArgAction, ArgMatches, Command};
use fastgate_cache::maintenance::Policy;
use fastgate_diag::{Diagnostic, codes};
use fastgate_home::{Home, ProjectId};
use fastgate_passes::PROJECT_CAP_BYTES;
use std::io;

pub const SPEC: Spec = Spec {
    name: "cache",
    group: Group::Setup,
    command,
    run,
    docs: &[
        Doc {
            path: "cache",
            examples: &[
                Example {
                    run: "fastgate cache status",
                    does: "Show cache sizes and disabled caches",
                },
                Example {
                    run: "fastgate cache --help",
                    does: "List the cache subcommands",
                },
            ],
            related: &["home status"],
            ..Doc::EMPTY
        },
        Doc {
            path: "cache status",
            examples: &[
                Example {
                    run: "fastgate cache status",
                    does: "Show results and tree passes under the shared cap, and disabled caches",
                },
                Example {
                    run: "fastgate cache status --project example --json",
                    does: "Show one project's cache status as JSON",
                },
            ],
            failing: &[no_home("FASTGATE_HOME= fastgate cache status")],
            schema: Some(include_str!(
                "../../../../schemas/commands/cache-status.json"
            )),
            env: Some(&[HOME_VAR]),
            ..Doc::EMPTY
        },
        Doc {
            path: "cache enable",
            examples: &[
                Example {
                    run: "fastgate cache enable --project example target:tests",
                    does: "Start fresh cache keys for the tests target in the named project",
                },
                Example {
                    run: "fastgate cache enable --config fastgate.toml tool:pytest",
                    does: "Clear the pytest disable marker for the project in the given config",
                },
            ],
            failing: &[no_home(
                "FASTGATE_HOME= fastgate cache enable --project example tests",
            )],
            schema: Some(include_str!(
                "../../../../schemas/commands/cache-enable.json"
            )),
            ..Doc::EMPTY
        },
        Doc {
            path: "cache prune",
            examples: &[
                Example {
                    run: "fastgate cache prune",
                    does: "Show what exceeds the home's retention limits",
                },
                Example {
                    run: "fastgate cache prune --project example --apply",
                    does: "Compact tree passes and remove expired artifacts for one project",
                },
            ],
            failing: &[no_home("FASTGATE_HOME= fastgate cache prune")],
            schema: Some(include_str!(
                "../../../../schemas/commands/cache-prune.json"
            )),
            env: Some(&[HOME_VAR]),
            ..Doc::EMPTY
        },
    ],
    env: CONFIG_VARS,
};

const fn no_home(run: &'static str) -> Example {
    Example {
        run,
        does: "Exit 2: FASTGATE_HOME is set but empty",
    }
}

fn command() -> Command {
    Command::new("cache")
        .about("Inspect and maintain cached passes and run artifacts")
        .subcommand_required(true)
        .subcommand(
            Command::new("status")
                .about("Show retained bytes and disabled caches by project")
                .arg(project("Only show this project")),
        )
        .subcommand(
            Command::new("enable")
                .about("Clear a disable marker or reset a target's tree keys")
                .arg(project("Project ID [default: the current project]"))
                .arg(config_file_arg().conflicts_with("project"))
                .arg(
                    Arg::new("name")
                        .required(true)
                        .value_name("TARGET_OR_TOOL")
                        .help("A name, target:NAME, tool:NAME, or the marker:HASH shown by status"),
                ),
        )
        .subcommand(
            Command::new("prune")
                .about("Preview or apply cache compaction and retention")
                .arg(project("Only prune this project"))
                .arg(
                    Arg::new("apply")
                        .long("apply")
                        .action(ArgAction::SetTrue)
                        .help("Apply compaction and retention [default: dry run]"),
                ),
        )
}

fn project(help: &'static str) -> Arg {
    Arg::new("project")
        .long("project")
        .value_name("ID")
        .help(help)
}

fn run(_: &Ctx, args: &ArgMatches) -> Result<Outcome, Failure> {
    let (command, args) = args.subcommand().expect("cache needs a subcommand");
    let located = fastgate_home::locate()?;
    let home = Home::existing(&located)?;
    let chosen = args
        .get_one::<String>("project")
        .map(|id| ProjectId::explicit(id))
        .transpose()?;
    match command {
        "status" => inspect::status(home.as_ref(), chosen.as_ref()),
        "prune" => inspect::prune(
            home.as_ref(),
            &located.path,
            chosen.as_ref(),
            args.get_flag("apply"),
        ),
        "enable" => {
            let project = match chosen {
                Some(project) => project,
                None => crate::runview::project_id(&crate::selection::load(args)?)?,
            };
            enable::run(
                home.as_ref(),
                &project,
                args.get_one::<String>("name").expect("required name"),
            )
        }
        _ => unreachable!("known cache subcommand"),
    }
}

fn policy(global: &fastgate_config::load::LoadedGlobal) -> Policy {
    let retention = &global.global.cache;
    Policy {
        keep_days: retention.keep_days.get(),
        max_pass_bytes: retention.max_pass_bytes.min(PROJECT_CAP_BYTES),
        max_trace_bytes: retention.max_trace_bytes,
    }
}

pub(crate) fn fault(action: &str, error: io::Error) -> Diagnostic {
    Diagnostic::error(
        &codes::home::HOME_IO,
        format!("cache {action} could not finish: {error}"),
    )
}
