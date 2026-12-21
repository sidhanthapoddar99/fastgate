//! `fastgate config show|explain|schema|migrate`: every option and where it came from, what a key
//! means, the JSON Schemas, and in-place migration from old keys.

mod cache;
mod migrate;
#[cfg(feature = "schema")]
mod schemas;

use super::load_args::{CONFIG_VARS, load_args, load_options, set_arg};
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use clap::{Arg, ArgAction, ArgMatches, Command};
use fastgate_diag::{Diagnostic, codes};
use fastgate_workspace::config::show::{Row, effective, set_values};
use fastgate_workspace::config::{LayerKind, LoadOptions, load};
use serde::Serialize;

const SHOW: Doc = Doc {
    path: "config show",
    examples: &[
        Example {
            run: "fastgate config show",
            does: "Every value set, with its file and line, variable or flag",
        },
        Example {
            run: "fastgate config show --effective --config fastgate.toml",
            does: "Every key in force in one named file, built-in defaults included",
        },
        Example {
            run: "fastgate config show --config-dir .fastgate-settings --tier heavy --budget 1m --set test.fail-fast=false",
            does: "Read the machine settings from a named folder and override the tier and budget",
        },
    ],
    failing: &[
        Example {
            run: "fastgate config show --config missing.toml",
            does: "Exit 2: the named project file does not exist",
        },
        Example {
            run: "fastgate config show --config-dir missing-dir",
            does: "Exit 2: the named settings directory has no fastgate.toml",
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
            run: "fastgate config explain test.budget --config fastgate.toml --tier heavy --budget 1m --set test.fail-fast=false",
            does: "What the time budget is and where the named project gets it with these flags",
        },
        Example {
            run: "fastgate config explain target.web.covered-by",
            does: "What a target's covered-by key does",
        },
        Example {
            run: "fastgate config explain t general.tier",
            does: "Which file and table won a setting for one target, and what lost",
        },
    ],
    failing: &[Example {
        run: "fastgate config explain general.tieer",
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
            does: "The JSON Schema of fastgate.toml, for an editor",
        },
        Example {
            run: "fastgate config schema --boundary",
            does: "The JSON Schema of a boundary's file, .fastgate/boundaries/<name>.toml",
        },
        Example {
            run: "fastgate config schema --resource",
            does: "The JSON Schema of one YAML resource file",
        },
        Example {
            run: "fastgate config schema --global",
            does: "The JSON Schema of the global fastgate.toml",
        },
    ],
    failing: &[Example {
        run: "fastgate config schema --global --fragment",
        does: "Exit 2: the two flags name different schemas",
    }],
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
        Some(("migrate", sub)) => !sub.get_flag("global"),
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
            "Every value some layer set, with the file, line and column, the variable or \
             the flag it came from, and the lower layers it overrides. Layers, lowest \
             first: built-in defaults, the global config, fastgate.toml with its includes \
             and the .fastgate/ folder, fastgate.extra.json, fastgate.local.toml with \
             .fastgate/local/*.toml, FASTGATE_* variables, flags.",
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
        .about("What a config key does, or which file and table won a setting for one target")
        .arg(
            Arg::new("first")
                .value_name("KEY|TARGET")
                .required(true)
                .help("A dotted key (general.tier, target.<name>.reaches), or a target name followed by a key"),
        )
        .arg(
            Arg::new("key")
                .value_name("KEY")
                .required(false)
                .help("The setting key to resolve for the named target"),
        )
        .args(load_args())
        .arg(set_arg())
}

fn schema_command() -> Command {
    Command::new("schema")
        .about(
            "Print the JSON Schema of one of the project's config files, or of the global config",
        )
        .arg(
            Arg::new("resource")
                .long("resource")
                .action(ArgAction::SetTrue)
                .conflicts_with_all(["global", "fragment", "boundary"])
                .help("The schema of .fastgate/resources/<name>.yaml"),
        )
        .arg(
            Arg::new("boundary")
                .long("boundary")
                .action(ArgAction::SetTrue)
                .conflicts_with_all(["global", "fragment"])
                .help("The schema of a boundary's file, .fastgate/boundaries/<name>.toml"),
        )
        .arg(
            Arg::new("global")
                .long("global")
                .action(ArgAction::SetTrue)
                .help("The global fastgate.toml's schema instead"),
        )
        .arg(
            Arg::new("fragment")
                .long("fragment")
                .action(ArgAction::SetTrue)
                .conflicts_with("global")
                .help("The schema of a part: an included file or fastgate.extra.json"),
        )
}

fn run(_ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    match m.subcommand() {
        Some(("show", sub)) => show(sub),
        Some(("migrate", sub)) => migrate::run(sub),
        #[cfg(feature = "schema")]
        Some(("explain", sub)) => schemas::explain_key(sub),
        #[cfg(feature = "schema")]
        Some(("schema", sub)) => Ok(schemas::schema(sub)),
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

fn show(m: &ArgMatches) -> Result<Outcome, Failure> {
    let (options, diagnostics) = load_options(m)?;
    show_config(&options, m.get_flag("effective"), diagnostics)
}

fn show_config(
    options: &LoadOptions,
    is_effective: bool,
    mut diagnostics: Vec<Diagnostic>,
) -> Result<Outcome, Failure> {
    let loaded = match load(options) {
        Ok(l) => l,
        Err(d) => {
            diagnostics.extend(d);
            return Err(Failure(diagnostics));
        }
    };
    diagnostics.extend(loaded.warnings.iter().cloned());
    let rows = if is_effective {
        effective(&loaded)
    } else {
        set_values(&loaded)
    };
    let files: Vec<FileRow<'_>> = loaded
        .layers
        .iter()
        .filter_map(|l| {
            Some(FileRow {
                layer: layer_name(&l.kind),
                file: l.file.as_deref()?,
            })
        })
        .collect();
    let mut text = format!("root: {}\n", loaded.root.display());
    if let Some(folder) = &loaded.machine_folder {
        text.push_str(&format!(
            "machine settings: {}  from {}\n",
            folder.path.display(),
            folder.source
        ));
    }
    for f in &files {
        text.push_str(&format!("{:<8} {}\n", f.layer, f.file.display()));
    }
    text.push('\n');
    rows.iter().for_each(|row| text.push_str(&row_text(row)));
    cache::write_exclusions(&mut text, &loaded.project.cache);
    Ok(Outcome::new()
        .text(text)
        .field("root", &loaded.root)
        .field("files", &files)
        .field("machine_folder", &loaded.machine_folder)
        .field("effective", is_effective)
        .field("values", &rows)
        .diagnostics(diagnostics)
        .next("fastgate config explain general.tier"))
}

#[derive(Serialize)]
struct FileRow<'a> {
    layer: &'a str,
    file: &'a std::path::Path,
}

fn row_text(row: &Row) -> String {
    let mut out = format!("{} = {}  ", row.key, row.value);
    match &row.from_key {
        Some(from) => out.push_str(&format!("from {from}, {}\n", row.source)),
        None => out.push_str(&format!("{}\n", row.source)),
    }
    for s in &row.overrides {
        out.push_str(&format!("  overrides {}  {}\n", s.value, s.source));
    }
    out
}

fn layer_name(kind: &LayerKind) -> &'static str {
    match kind {
        LayerKind::Global => "global",
        LayerKind::Reserve => "reserve",
        LayerKind::Project => "project",
        LayerKind::Include => "include",
        LayerKind::Extra => "extra",
        LayerKind::Local => "local",
        LayerKind::Env => "env",
        LayerKind::Flags => "flags",
    }
}

#[cfg(test)]
mod tests;
