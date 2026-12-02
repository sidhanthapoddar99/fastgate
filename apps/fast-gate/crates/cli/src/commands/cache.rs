//! Inspect and maintain this fast-gate home's reusable results and run artifacts.

use super::load_args::{CONFIG_VARS, HOME_VAR, config_file_arg};
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use clap::{Arg, ArgAction, ArgMatches, Command};
use fast_gate_cache::maintenance::{self, Enable, Policy, RunActivity};
use fast_gate_diag::{Diagnostic, codes};
use fast_gate_home::{Home, ProjectId};
use std::{fmt::Write, io, time::SystemTime};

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
                    run: "fast-gate cache status",
                    does: "Show cache sizes and disabled caches",
                },
                Example {
                    run: "fast-gate cache --help",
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
                    run: "fast-gate cache status",
                    does: "Show sizes and disabled caches by project",
                },
                Example {
                    run: "fast-gate cache status --project example --json",
                    does: "Show one project's cache status as JSON",
                },
            ],
            failing: &[no_home("FASTGATE_HOME= fast-gate cache status")],
            schema: Some(include_str!("../../../../schemas/commands/cache-status.json")),
            env: Some(&[HOME_VAR]),
            ..Doc::EMPTY
        },
        Doc {
            path: "cache enable",
            examples: &[
                Example {
                    run: "fast-gate cache enable --project example target:tests",
                    does: "Clear the tests target's disable marker in the named project",
                },
                Example {
                    run: "fast-gate cache enable --config fast-gate.toml tool:pytest",
                    does: "Clear the pytest disable marker for the project in the given config",
                },
            ],
            failing: &[no_home("FASTGATE_HOME= fast-gate cache enable --project example tests")],
            schema: Some(include_str!("../../../../schemas/commands/cache-enable.json")),
            ..Doc::EMPTY
        },
        Doc {
            path: "cache prune",
            examples: &[
                Example {
                    run: "fast-gate cache prune",
                    does: "Show what exceeds the home's retention limits",
                },
                Example {
                    run: "fast-gate cache prune --project example --apply",
                    does: "Remove entries that exceed the retention limits for one project",
                },
            ],
            failing: &[no_home("FASTGATE_HOME= fast-gate cache prune")],
            schema: Some(include_str!("../../../../schemas/commands/cache-prune.json")),
            env: Some(&[HOME_VAR]),
            ..Doc::EMPTY
        },
    ],
    env: CONFIG_VARS,
};

const fn no_home(run: &'static str) -> Example {
    Example { run, does: "Exit 2: FASTGATE_HOME is set but empty" }
}

fn command() -> Command {
    Command::new("cache")
        .about("Inspect and maintain cached passes and run artifacts")
        .subcommand_required(true)
        .subcommand(Command::new("status")
            .about("Show retained bytes and disabled caches by project")
            .arg(project("Only show this project")))
        .subcommand(Command::new("enable")
            .about("Clear one disable marker after investigating its disagreement")
            .arg(project("Project ID [default: the current project]"))
            .arg(config_file_arg().conflicts_with("project"))
            .arg(Arg::new("name").required(true).value_name("TARGET_OR_TOOL")
                .help("A name, target:NAME, tool:NAME, or the marker:HASH shown by status")))
        .subcommand(Command::new("prune")
            .about("Preview or remove retained entries over the home's limits")
            .arg(project("Only prune this project"))
            .arg(Arg::new("apply").long("apply").action(ArgAction::SetTrue)
                .help("Delete the entries selected by retention [default: dry run]")))
}

fn project(help: &'static str) -> Arg {
    Arg::new("project").long("project").value_name("ID").help(help)
}

fn run(_: &Ctx, args: &ArgMatches) -> Result<Outcome, Failure> {
    let (command, args) = args.subcommand().expect("cache needs a subcommand");
    let located = fast_gate_home::locate()?;
    let home = Home::existing(&located)?;
    let chosen = args.get_one::<String>("project").map(|id| ProjectId::explicit(id)).transpose()?;
    match command {
        "status" => status(home.as_ref(), chosen.as_ref()),
        "prune" => prune(home.as_ref(), &located.path, chosen.as_ref(), args.get_flag("apply")),
        "enable" => {
            let project = match chosen {
                Some(project) => project,
                None => crate::runview::project_id(&crate::selection::load(args)?)?,
            };
            enable(home.as_ref(), &project, args.get_one::<String>("name").expect("required name"))
        }
        _ => unreachable!("known cache subcommand"),
    }
}

fn status(home: Option<&Home>, project: Option<&ProjectId>) -> Result<Outcome, Failure> {
    let projects = home.map(|home| maintenance::status(home, project))
        .transpose().map_err(|error| fault("status", error))?.unwrap_or_default();
    let mut text = String::new();
    for status in &projects {
        let _ = writeln!(text, "{} — {} bytes of passes, {} bytes of trace history, {} bytes of run artifacts",
            status.project, status.pass_bytes, status.trace_bytes, status.run_bytes);
        for entry in &status.disabled {
            let _ = writeln!(text, "  {} disabled at Unix time {} ms — {}",
                entry.selector, entry.disabled_at_unix_ms, entry.reason);
        }
    }
    if projects.is_empty() {
        text.push_str("No project cache or run artifacts found.\n");
    }
    Ok(Outcome::new().text(text).field("projects", projects))
}

fn enable(home: Option<&Home>, project: &ProjectId, name: &str) -> Result<Outcome, Failure> {
    let result = home.map(|home| maintenance::enable(home, project, name))
        .transpose().map_err(|error| fault("enable", error))?.unwrap_or(Enable::Absent);
    let outcome = Outcome::new().field("project", project).field("enable", &result);
    Ok(match result {
        Enable::Cleared { disabled } => outcome.text(format!(
            "{project}: cleared {} (disabled at Unix time {} ms: {})",
            disabled.selector, disabled.disabled_at_unix_ms, disabled.reason
        )),
        Enable::Absent => outcome.text(format!("{project}: no disable marker for {name}")),
        Enable::Ambiguous => outcome.diagnostics([Diagnostic::error(
            &codes::cli::USAGE,
            format!("{project}: {name} matches a target and a tool. Use target:{name} or tool:{name}."),
        )]),
    })
}

fn prune(
    home: Option<&Home>,
    path: &std::path::Path,
    project: Option<&ProjectId>,
    apply: bool,
) -> Result<Outcome, Failure> {
    let global = fast_gate_config::load_global(home.map_or(path, Home::root)).map_err(Failure)?;
    let projects = home.map(|home| maintenance::prune(
        home, project, policy(&global), apply, SystemTime::now(),
    )).transpose().map_err(|error| fault("prune", error))?.unwrap_or_default();
    let word = if apply { "Removed" } else { "Would remove" };
    let mut text = String::new();
    for (id, pruned) in &projects {
        let _ = writeln!(text, "{id} — {word} {} passes, {} trace entries and {} run folders ({} bytes).",
            pruned.passes, pruned.traces, pruned.runs, pruned.bytes);
        if pruned.busy {
            text.push_str("  Kept artifacts in use or with unverified retirement.\n");
        }
    }
    if projects.is_empty() {
        text.push_str("No project cache or run artifacts found.\n");
    }
    Ok(Outcome::new().text(text).field("applied", apply).field("projects", projects)
        .diagnostics(global.warnings))
}

fn policy(global: &fast_gate_config::load::LoadedGlobal) -> Policy {
    let retention = &global.global.cache;
    Policy {
        keep_days: retention.keep_days.get(),
        max_pass_bytes: retention.max_pass_bytes,
        max_trace_bytes: retention.max_trace_bytes,
    }
}

pub(crate) fn fault(action: &str, error: io::Error) -> Diagnostic {
    Diagnostic::error(&codes::home::HOME_IO, format!("cache {action} could not finish: {error}"))
}

#[derive(Debug)]
pub(crate) struct Activity {
    home: Home,
    project: ProjectId,
    live: RunActivity,
    automatic: bool,
}

impl Activity {
    pub(crate) fn start(home: &Home, project: &ProjectId, automatic: bool) -> Result<Self, Failure> {
        let live = RunActivity::start(home, project).map_err(|error| fault("run lock", error))?;
        Ok(Self { home: home.clone(), project: project.clone(), live, automatic })
    }

    pub(crate) fn finish(self) -> io::Result<()> {
        let Self { home, project, live, automatic } = self;
        drop(live);
        if !automatic {
            return Ok(());
        }
        let root = home.root().to_owned();
        maintenance::prune_automatically(&home, &project, move || {
            let global = fast_gate_config::load_global(&root).map_err(|errors| {
                io::Error::other(errors.into_iter().map(|error| error.cause).collect::<Vec<_>>().join(", "))
            })?;
            Ok(policy(&global))
        })
    }
}
