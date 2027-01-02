//! Inspect and maintain this fastgate home's reusable results, builds and run artifacts.

pub(crate) mod by_days;
pub(crate) mod daily;
mod inspect;
pub(crate) mod old_builds;
pub(crate) mod old_servers;
pub(crate) mod ram;

use super::load_args::HOME_VAR;
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use clap::{Arg, ArgAction, ArgMatches, Command};
use fastgate_cache::maintenance::Policy;
use fastgate_diag::{Diagnostic, codes};
use fastgate_store::{Home, ProjectId};
use std::io;

/// Project IDs start with a letter or digit. Hidden cache directories, including Go's
/// short temporary folder, never identify a project.
pub(super) fn project_name(name: &std::ffi::OsStr) -> bool {
    name.as_encoded_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
}

pub(crate) const SPEC: Spec = Spec {
    name: "cache",
    group: Group::Setup,
    project: crate::frame::spec::Project::Anywhere,
    command,
    run,
    docs: &[
        Doc {
            path: "cache",
            examples: &[
                Example {
                    run: "fastgate cache status",
                    does: "Show retained result and run artifact sizes",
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
                    does: "Show retained results, build lanes, CMake and lint builds, run artifacts and old Rust builds",
                },
                Example {
                    run: "fastgate cache status --project example --json",
                    does: "Show one project's cache status as JSON",
                },
            ],
            failing: &[no_home("FASTGATE_HOME= fastgate cache status")],
            schema: Some(include_str!(
                "../../../../../schemas/commands/cache-status.json"
            )),
            env: Some(&[HOME_VAR]),
            ..Doc::EMPTY
        },
        Doc {
            path: "cache clear-ram",
            examples: &[
                Example {
                    run: "fastgate cache clear-ram",
                    does: "Save eligible files and release idle RAM cache entries",
                },
                Example {
                    run: "fastgate cache clear-ram --json",
                    does: "Release idle builds and report the number of bytes freed",
                },
            ],
            failing: &[no_home("FASTGATE_HOME= fastgate cache clear-ram")],
            schema: Some(include_str!(
                "../../../../../schemas/commands/cache-clear-ram.json"
            )),
            env: Some(&[HOME_VAR]),
            related: &["doctor"],
            ..Doc::EMPTY
        },
        Doc {
            path: "cache prune",
            examples: &[
                Example {
                    run: "fastgate cache prune",
                    does: "Show what exceeds the retention limits, and the builds that can go",
                },
                Example {
                    run: "fastgate cache prune --project example --apply",
                    does: "Remove them for one project",
                },
            ],
            failing: &[no_home("FASTGATE_HOME= fastgate cache prune")],
            schema: Some(include_str!(
                "../../../../../schemas/commands/cache-prune.json"
            )),
            env: Some(&[HOME_VAR]),
            ..Doc::EMPTY
        },
    ],
    env: &[HOME_VAR],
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
                .about("Show retained bytes by project")
                .arg(project("Only show this project")),
        )
        .subcommand(
            Command::new("clear-ram")
                .about("Clear idle RAM cache entries across all checkouts")
                .after_help("Acts immediately. Busy entries stay in RAM. Run fastgate doctor to see what each checkout holds."),
        )
        .subcommand(
            Command::new("prune")
                .about("Preview or apply cache retention")
                .after_help("Manual pruning applies max-pass-bytes to result files. Graph retention follows cache-days. See fastgate help config-files.")
                .arg(project("Only prune this project"))
                .arg(
                    Arg::new("apply")
                        .long("apply")
                        .action(ArgAction::SetTrue)
                        .help("Apply retention [default: dry run]"),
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
    let located = fastgate_store::locate()?;
    if command == "clear-ram" {
        let freed =
            ram::clear(&located.path).map_err(|why| fault(command, io::Error::other(why)))?;
        return Ok(Outcome::new()
            .text(format!(
                "Freed {} from the RAM cache (Rust {}, recipes {}).",
                fastgate_base::format::bytes(freed.total()),
                fastgate_base::format::bytes(freed.rust),
                fastgate_base::format::bytes(freed.recipes),
            ))
            .field("freed_bytes", freed.total())
            .field("rust", freed.rust)
            .field("recipes", freed.recipes));
    }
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
        _ => unreachable!("known cache subcommand"),
    }
}

fn policy(retention: &fastgate_workspace::config::keys::global::RetentionSection) -> Policy {
    Policy {
        max_pass_bytes: retention.max_pass_bytes,
        max_trace_bytes: retention.max_trace_bytes,
    }
}

pub(crate) fn fault(action: &str, error: io::Error) -> Diagnostic {
    Diagnostic::error(
        &codes::home::HOME_IO,
        format!("cache {action} could not finish: {error}"),
    )
}
