//! `fast-gate config show|explain|schema`: every option and where it came from, what a key
//! means, and the JSON Schemas. Also the arguments every command that loads the config takes.

use super::{Example, Reply, examples_help};
use clap::{Arg, ArgAction, ArgMatches, Command};
use fast_gate_config::explain::{Explanation, explain};
use fast_gate_config::show::{Row, effective, set_values};
use fast_gate_config::{FlagValue, LayerKind, LoadOptions, OPTIONS, load};
use fast_gate_diag::{Diagnostic, codes};
use serde_json::{Map, Value};
use std::path::PathBuf;

pub const EXAMPLES: &[(&str, &[Example])] = &[
    (
        "config show",
        &[
            Example {
                run: &["config", "show"],
                does: "Every value set, with its file and line, variable or flag",
            },
            Example {
                run: &["config", "show", "--effective"],
                does: "Every key in force, built-in defaults included",
            },
            Example {
                run: &["config", "show", "--tier", "heavy"],
                does: "What the config is when a flag sets the default tier",
            },
        ],
    ),
    (
        "config explain",
        &[
            Example {
                run: &["config", "explain", "defaults.budget"],
                does: "What the time budget is, its default and its variable",
            },
            Example {
                run: &["config", "explain", "target.<name>.covered-by"],
                does: "What a target's covered-by key does",
            },
        ],
    ),
    (
        "config schema",
        &[
            Example {
                run: &["config", "schema"],
                does: "The JSON Schema of fast-gate.toml, for an editor",
            },
            Example {
                run: &["config", "schema", "--global"],
                does: "The JSON Schema of the global config.toml",
            },
            Example {
                run: &["config", "schema", "--fragment"],
                does: "The JSON Schema of an included file or fast-gate.extra.json",
            },
        ],
    ),
];

/// `--config` and one flag per option a flag can set. Every command that loads the config takes
/// these, so a flag means the same thing everywhere.
pub fn load_args() -> Vec<Arg> {
    let mut args = vec![
        Arg::new("config")
            .long("config")
            .value_name("PATH")
            .value_parser(clap::value_parser!(PathBuf))
            .help("The project file to read [env: FASTGATE_CONFIG] [default: the first fast-gate.toml in this folder or above]"),
    ];
    for opt in OPTIONS {
        let name = opt.flag.trim_start_matches("--");
        args.push(
            Arg::new(opt.key)
                .long(name)
                .value_name("VALUE")
                .help(format!(
                    "Sets `{}` over every config file [env: {}] [default: from the config files]",
                    opt.key, opt.env
                )),
        );
    }
    args
}

/// The `FASTGATE_*` variables the program reads outside the config crate. The frame replaces
/// this with the union of every command's declared variables.
const OTHER_VARS: &[&str] = &["FASTGATE_HOME"];

/// The load options these arguments, the process's environment and fast-gate's home give, and
/// the warnings reading the environment raised. A failure is a list, as a failed load is.
pub fn load_options(
    m: &ArgMatches,
    home: Option<PathBuf>,
) -> Result<(LoadOptions, Vec<Diagnostic>), Vec<Diagnostic>> {
    let cwd = std::env::current_dir().map_err(|e| {
        vec![Diagnostic::error(
            &codes::cli::INTERNAL,
            format!("the current folder could not be read: {e}"),
        )]
    })?;
    let flags = OPTIONS
        .iter()
        .filter_map(|opt| {
            m.get_one::<String>(opt.key).map(|v| FlagValue {
                key: opt.key.to_owned(),
                value: v.clone(),
            })
        })
        .collect();
    LoadOptions::from_process(
        cwd,
        m.get_one::<PathBuf>("config").cloned(),
        home,
        flags,
        OTHER_VARS,
    )
}

pub fn command() -> Command {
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
             first: built-in defaults, the global config, fast-gate.toml and its includes, \
             fast-gate.extra.json, FASTGATE_* variables, flags.",
        )
        .arg(
            Arg::new("effective")
                .long("effective")
                .action(ArgAction::SetTrue)
                .help("Show every key in force, with built-in defaults and inherited values too"),
        )
        .args(load_args())
        .after_help(examples_help(EXAMPLES, "config show"))
}

fn explain_command() -> Command {
    Command::new("explain")
        .about("What a config key does, its type and its default")
        .arg(
            Arg::new("key")
                .required(true)
                .help("A dotted key, such as defaults.tier, rule.paths or target.<name>.reaches"),
        )
        .after_help(examples_help(EXAMPLES, "config explain"))
}

fn schema_command() -> Command {
    Command::new("schema")
        .about("Print the JSON Schema of fast-gate.toml, or of the global config")
        .arg(
            Arg::new("global")
                .long("global")
                .action(ArgAction::SetTrue)
                .help("The global config.toml's schema instead"),
        )
        .arg(
            Arg::new("fragment")
                .long("fragment")
                .action(ArgAction::SetTrue)
                .conflicts_with("global")
                .help("The schema of a part: an included file or fast-gate.extra.json"),
        )
        .after_help(examples_help(EXAMPLES, "config schema"))
}

pub fn reply(m: &ArgMatches, home: Option<PathBuf>) -> Reply {
    match m.subcommand() {
        Some(("show", sub)) => show(sub, home),
        Some(("explain", sub)) => explain_key(sub),
        Some(("schema", sub)) => schema(sub),
        _ => Reply::failed(vec![Diagnostic::error(
            &codes::cli::USAGE,
            "`config` needs a subcommand: show, explain or schema",
        )]),
    }
}

fn schema(m: &ArgMatches) -> Reply {
    let schema = if m.get_flag("global") {
        fast_gate_config::schema::global()
    } else if m.get_flag("fragment") {
        fast_gate_config::schema::fragment()
    } else {
        fast_gate_config::schema::project()
    };
    let mut r = Reply {
        text: format!("{}\n", pretty(&schema)),
        ..Reply::default()
    };
    r.fields.insert("schema".into(), schema);
    r
}

fn show(m: &ArgMatches, home: Option<PathBuf>) -> Reply {
    let (options, mut warnings) = match load_options(m, home) {
        Ok(o) => o,
        Err(diags) => return Reply::failed(diags),
    };
    let loaded = match load(&options) {
        Ok(l) => l,
        Err(diags) => return Reply::failed([diags, warnings].concat()),
    };
    warnings.extend(loaded.warnings.iter().cloned());
    let is_effective = m.get_flag("effective");
    let rows = if is_effective {
        effective(&loaded)
    } else {
        set_values(&loaded)
    };
    let files: Vec<_> = loaded
        .layers
        .iter()
        .filter_map(|l| Some((layer_name(&l.kind), l.file.clone()?)))
        .collect();
    let mut text = format!("root: {}\n", loaded.root.display());
    for (layer, file) in &files {
        text.push_str(&format!("{layer:<8} {}\n", file.display()));
    }
    text.push('\n');
    rows.iter().for_each(|row| text.push_str(&row_text(row)));
    let mut r = Reply {
        text,
        diagnostics: warnings,
        next: vec!["fast-gate config explain <key>".into()],
        ..Reply::default()
    };
    let files: Vec<_> = files
        .iter()
        .map(|(layer, file)| FileRow { layer, file })
        .collect();
    r.field("root", &loaded.root);
    r.field("files", &files);
    r.field("effective", &is_effective);
    r.field("values", &rows);
    r
}

#[derive(serde::Serialize)]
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
        LayerKind::Project => "project",
        LayerKind::Include => "include",
        LayerKind::Extra => "extra",
        LayerKind::Env => "env",
        LayerKind::Flags => "flags",
    }
}

fn explain_key(m: &ArgMatches) -> Reply {
    let key = m.get_one::<String>("key").map_or("", String::as_str);
    match explain(key) {
        Ok(e) => Reply {
            text: explanation_text(&e),
            fields: match serde_json::to_value(&e) {
                Ok(Value::Object(map)) => map,
                _ => Map::new(),
            },
            ..Reply::default()
        },
        Err(d) => Reply::failed(vec![d]),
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
