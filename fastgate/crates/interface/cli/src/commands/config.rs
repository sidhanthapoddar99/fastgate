//! `fastgate config show|explain|schema|migrate`: every option and where it came from, what a key
//! means, the JSON Schemas, and in-place migration from old keys.

mod migrate;
#[cfg(feature = "schema")]
mod schemas;
mod show;

use super::load_args::{CONFIG_VARS, load_args, set_arg};
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use clap::{Arg, ArgAction, ArgMatches, Command};
use fastgate_diag::{Diagnostic, codes};
use fastgate_workspace::config::form::keys::words::Language;

const SHOW: Doc = Doc {
    path: "config show",
    examples: &[
        Example {
            run: "fastgate config show",
            does: "Every value set, with its file and line, variable or flag",
        },
        Example {
            run: "fastgate config show --effective --config .fastgate/fastgate.yaml",
            does: "Every key in force in one named file, built-in defaults included",
        },
        Example {
            run: "fastgate config show --config-dir .fastgate-settings --case-limit 1m --limit 30m --set checks.fail-fast=false",
            does: "Read the settings of this computer from a named folder and set two limits",
        },
    ],
    failing: &[
        Example {
            run: "fastgate config show --config missing.toml",
            does: "Exit 2: the named project file does not exist",
        },
        Example {
            run: "fastgate config show --config-dir missing-dir",
            does: "Exit 2: the named settings folder has no fastgate.yaml",
        },
    ],
    related: &["config schema", "check"],
    schema: Some(include_str!(
        "../../../../../schemas/commands/config-show.json"
    )),
    ..Doc::EMPTY
};

const EXPLAIN: Doc = Doc {
    path: "config explain",
    examples: &[
        Example {
            run: "fastgate config explain checks.case-limit --config .fastgate/fastgate.yaml --case-limit 1m --limit 30m --set checks.fail-fast=false",
            does: "What the time limit of one test is, and where the named project gets it with these flags",
        },
        Example {
            run: "fastgate config explain api.unit.limit",
            does: "The same for one check, with the wider key or file it comes from and what lost",
        },
        Example {
            run: "fastgate config explain languages.rust.build-type",
            does: "What a key of a language's file means, and its normal value",
        },
    ],
    failing: &[Example {
        run: "fastgate config explain checks.case-limt",
        does: "Exit 2: no config key has this name",
    }],
    related: &["config show"],
    schema: Some(include_str!(
        "../../../../../schemas/commands/config-explain.json"
    )),
    ..Doc::EMPTY
};

const SCHEMA: Doc = Doc {
    path: "config schema",
    examples: &[
        Example {
            run: "fastgate config schema",
            does: "The JSON Schema of .fastgate/fastgate.yaml, for an editor",
        },
        Example {
            run: "fastgate config schema --boundary",
            does: "The JSON Schema of a boundary's file, .fastgate/boundaries/<name>.yaml",
        },
        Example {
            run: "fastgate config schema --home --language rust",
            does: "The JSON Schema of this computer's file for Rust, ~/.fastgate/languages/rust.yaml",
        },
    ],
    failing: &[
        Example {
            run: "fastgate config schema --boundary --recipe",
            does: "Exit 2: the two flags name different files",
        },
        Example {
            run: "fastgate config schema --resource --skip",
            does: "Exit 2: so do these two",
        },
    ],
    related: &["config show"],
    schema: Some(include_str!(
        "../../../../../schemas/commands/config-schema.json"
    )),
    env: Some(&[]),
    ..Doc::EMPTY
};

pub(crate) const SPEC: Spec = Spec {
    name: "config",
    group: Group::Setup,
    project: crate::frame::spec::Project::When(|args| match args.subcommand() {
        Some(("schema", _)) => false,
        Some(("explain", sub)) => sub.contains_id("key"),
        // It looks for the old files itself, and a missing one is no reason for `fastgate init`.
        Some(("migrate", sub)) => !sub.get_flag("global") && !sub.contains_id("config"),
        _ => true,
    }),
    command,
    run,
    docs: &[
        Doc {
            path: "config",
            examples: &[
                Example {
                    run: "fastgate config show",
                    does: "Every value set, with its source",
                },
                Example {
                    run: "fastgate config --help",
                    does: "List the config subcommands",
                },
            ],
            related: &["check", "help config-files"],
            ..Doc::EMPTY
        },
        SHOW,
        EXPLAIN,
        SCHEMA,
        migrate::MIGRATE,
    ],
    env: CONFIG_VARS,
};

fn command() -> Command {
    Command::new("config")
        .about("Show the config in force and where each value came from")
        .subcommand_required(true)
        .subcommand(show_command())
        .subcommand(explain_command())
        .subcommand(schema_command())
        .subcommand(migrate::command())
}

fn show_command() -> Command {
    Command::new("show")
        .about("Every value set, with its source and what it overrides")
        .long_about(
            "Every value some layer set, with the file, line and column, the variable or the flag \
             it came from, and the lower layers it overrides. Layers, lowest first: built-in \
             defaults, ~/.fastgate/, .fastgate/fastgate.yaml with .fastgate/languages/, \
             .fastgate/local/, the boundary, its group of tests, FASTGATE_* variables, flags.",
        )
        .arg(
            Arg::new("effective")
                .long("effective")
                .action(ArgAction::SetTrue)
                .help("Show every key in force, with built-in defaults and inherited values too"),
        )
        .args(load_args())
        .arg(set_arg())
}

fn explain_command() -> Command {
    Command::new("explain")
        .about("What a config key means, its normal value, and what is in force and from where")
        .arg(
            Arg::new("first")
                .value_name("KEY")
                .required(true)
                .help("A key in the words of the files, with dots: checks.case-limit, <boundary>.<test>.limit"),
        )
        .arg(
            Arg::new("key")
                .value_name("REST")
                .required(false)
                .help("The rest of the key, when the first word is the name of a check"),
        )
        .args(load_args())
        .arg(set_arg())
}

/// The kinds of file that `config schema` knows beside `fastgate.yaml` and the languages.
const FILES: [(&str, &str); 5] = [
    ("boundary", "The schema of .fastgate/boundaries/<name>.yaml"),
    ("recipe", "The schema of .fastgate/recipes/<name>.yaml"),
    ("resource", "The schema of .fastgate/resources/<name>.yaml"),
    ("skip", "The schema of .fastgate/skip.yaml"),
    (
        "home",
        "The schema of this computer's file, ~/.fastgate/fastgate.yaml",
    ),
];
const LANGUAGE: &str = "language";

fn schema_command() -> Command {
    let flag = |(name, help): (&'static str, &'static str)| {
        let others = FILES.into_iter().map(|(other, _)| other);
        let others = others.filter(|other| *other != name);
        let flag = Arg::new(name)
            .long(name)
            .action(ArgAction::SetTrue)
            .conflicts_with_all(others)
            .help(help);
        // The home has a file for a language too.
        match name {
            "home" => flag,
            _ => flag.conflicts_with(LANGUAGE),
        }
    };
    Command::new("schema")
        .about("Print the JSON Schema of one of the project's config files, or of this computer's")
        .args(FILES.map(flag))
        .arg(
            Arg::new(LANGUAGE)
                .long(LANGUAGE)
                .value_name("NAME")
                .value_parser(Language::ALL.map(Language::word))
                .help("The schema of .fastgate/languages/<name>.yaml"),
        )
}

fn run(_ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    match m.subcommand() {
        Some(("show", sub)) => show::show(sub),
        Some(("migrate", sub)) => migrate::run(sub),
        #[cfg(feature = "schema")]
        Some(("explain", sub)) => schemas::explain_key(sub),
        #[cfg(feature = "schema")]
        Some(("schema", sub)) => schemas::schema(sub),
        #[cfg(not(feature = "schema"))]
        Some((name @ ("explain" | "schema"), _)) => Err(Diagnostic::error(
            &codes::cli::MISSING_COMMAND,
            format!("`fastgate config {name}` is not in this build: it was built without the `schema` feature"),
        )
        .into()),
        _ => Err(Diagnostic::error(
            &codes::cli::MISSING_COMMAND,
            "`fastgate config` needs a subcommand: show, explain, schema or migrate",
        )
        .into()),
    }
}

#[cfg(test)]
mod tests;
