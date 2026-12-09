//! `fastgate config show|explain|schema`: every option and where it came from, what a key
//! means, and the JSON Schemas.

mod cache;

use super::load_args::{CONFIG_VARS, load_args, load_options};
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use clap::{Arg, ArgAction, ArgMatches, Command};
use fastgate_diag::{Diagnostic, codes};
use fastgate_workspace::config::explain::{Explanation, explain};
use fastgate_workspace::config::show::{Row, effective, set_values};
use fastgate_workspace::config::{LayerKind, LoadOptions, load};
use serde::Serialize;
use serde_json::Value;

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
            run: "fastgate config show --config-dir .fastgate-settings --tier heavy --budget 1m",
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
            run: "fastgate config explain defaults.budget --config fastgate.toml --tier heavy --budget 1m",
            does: "What the time budget is and where the named project gets it with these flags",
        },
        Example {
            run: "fastgate config explain target.web.covered-by",
            does: "What a target's covered-by key does",
        },
    ],
    failing: &[Example {
        run: "fastgate config explain defaults.tieer",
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
            run: "fastgate config schema --global",
            does: "The JSON Schema of the global fastgate.toml",
        },
        Example {
            run: "fastgate config schema --fragment",
            does: "The JSON Schema of an included file or fastgate.extra.json",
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
}

fn show_command() -> Command {
    Command::new("show")
        .about("Every value set, with its source and what it overrides")
        .long_about(
            "Every value some layer set, with the file, line and column, the variable or \
             the flag it came from, and the lower layers it overrides. Layers, lowest \
             first: built-in defaults, the global config, fastgate.toml and its includes, \
             fastgate.extra.json, fastgate.local.toml, FASTGATE_* variables, flags.",
        )
        .arg(
            Arg::new("effective")
                .long("effective")
                .action(ArgAction::SetTrue)
                .help("Show every key in force, with built-in defaults and inherited values too"),
        )
        .args(load_args())
}

fn explain_command() -> Command {
    Command::new("explain")
        .about("What a config key does, its default and its source in this project")
        .arg(
            Arg::new("key")
                .required(true)
                .help("A dotted key, such as defaults.tier, rule.paths or target.<name>.reaches"),
        )
        .args(load_args())
}

fn schema_command() -> Command {
    Command::new("schema")
        .about("Print the JSON Schema of fastgate.toml, or of the global config")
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
        Some(("explain", sub)) => explain_key(sub),
        Some(("schema", sub)) => Ok(schema(sub)),
        _ => Err(Diagnostic::error(
            &codes::cli::MISSING_COMMAND,
            "`fastgate config` needs a subcommand: show, explain or schema",
        )
        .into()),
    }
}

fn schema(m: &ArgMatches) -> Outcome {
    let schema = if m.get_flag("global") {
        fastgate_workspace::config::schema::global()
    } else if m.get_flag("fragment") {
        fastgate_workspace::config::schema::fragment()
    } else {
        fastgate_workspace::config::schema::project()
    };
    Outcome::new()
        .text(format!("{}\n", pretty(&schema)))
        .field("schema", &schema)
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
        .next("fastgate config explain defaults.tier"))
}

#[derive(Serialize)]
struct FileRow<'a> {
    layer: &'a str,
    file: &'a std::path::Path,
}

fn explain_key(m: &ArgMatches) -> Result<Outcome, Failure> {
    let key = m.get_one::<String>("key").map_or("", String::as_str);
    let e = explain(key)?;
    let mut text = explanation_text(&e);
    let (options, mut diagnostics) = load_options(m)?;
    let source = match load(&options) {
        Ok(loaded) => {
            diagnostics.extend(loaded.warnings.iter().cloned());
            if matches!(
                e.key.as_str(),
                "cache"
                    | "cache.exclude"
                    | "cache.default-excludes"
                    | "cache.git-ignore"
                    | "cache.include-ignored"
            ) {
                cache::write_exclusions(&mut text, &loaded.project.cache);
            }
            effective(&loaded)
                .into_iter()
                .find(|row| row.key == key)
                .map(|row| row.source)
        }
        Err(faults) if matches!(&options.find, fastgate_workspace::config::Find::File(_)) => {
            return Err(Failure(faults));
        }
        // The schema remains available when there is no valid project to describe.
        Err(_) => None,
    };
    if let Some(source) = &source {
        text.push_str(&format!("source: {source}\n"));
    }
    let mut out = Outcome::new().text(text).diagnostics(diagnostics);
    if let Some(source) = source {
        out = out.field("source", &source);
    }
    if let Ok(Value::Object(map)) = serde_json::to_value(&e) {
        for (k, v) in map {
            out = out.field(&k, v);
        }
    }
    Ok(out)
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

fn explanation_text(e: &Explanation) -> String {
    let mut out = format!("{}  ({})\n", e.key, e.files.join(", "));
    if !e.description.is_empty() {
        out.push_str(&format!("  {}\n", e.description.replace('\n', "\n  ")));
    }
    out.push_str(&format!("  type: {}\n", e.kind));
    for a in &e.allowed {
        match &a.description {
            Some(d) => out.push_str(&format!("    {}  {d}\n", a.value)),
            None => out.push_str(&format!("    {}\n", a.value)),
        }
    }
    if let Some(p) = &e.pattern {
        out.push_str(&format!("  pattern: {p}\n"));
    }
    if let Some(d) = &e.default {
        out.push_str(&format!("  default: {d}\n"));
    }
    if !e.keys.is_empty() {
        out.push_str(&format!("  keys: {}\n", e.keys.join(", ")));
    }
    if let (Some(env), Some(flag)) = (e.env, e.flag) {
        out.push_str(&format!("  set by: {env}, {flag}\n"));
    }
    out
}

fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default()
}

#[cfg(test)]
mod tests;
