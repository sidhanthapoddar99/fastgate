//! `fast-gate config show|explain|schema`: every option and where it came from, what a key
//! means, and the JSON Schemas. Also the arguments every command that loads the config takes.

use crate::render;
use clap::{Arg, ArgAction, ArgMatches, Command};
use fast_gate_config::explain::{Explanation, explain};
use fast_gate_config::show::{Row, effective, set_values};
use fast_gate_config::{FlagValue, LayerKind, LoadOptions, Loaded, OPTIONS, load};
use serde_json::json;
use std::path::PathBuf;

/// The version of every JSON document this module prints.
const SCHEMA_VERSION: u32 = 1;

/// `--config` and one flag per option a flag can set. Every command that loads the config takes
/// these, so a flag means the same thing everywhere.
pub fn load_args() -> Vec<Arg> {
    let mut args = vec![
        Arg::new("config")
            .long("config")
            .value_name("PATH")
            .value_parser(clap::value_parser!(PathBuf))
            .help("The project file to read [env: FASTGATE_CONFIG] [default: the first fast-gate.toml here or above]"),
    ];
    for opt in OPTIONS {
        let name = opt.flag.trim_start_matches("--");
        args.push(
            Arg::new(opt.key)
                .long(name)
                .value_name("VALUE")
                .help(format!(
                    "Sets `{}` over every config file [env: {}]",
                    opt.key, opt.env
                )),
        );
    }
    args
}

/// The load options these arguments, the process's environment and its folder give.
pub fn load_options(m: &ArgMatches) -> Result<LoadOptions, u8> {
    let cwd = std::env::current_dir().map_err(|e| {
        eprintln!("error[FG1999]: the current folder could not be read: {e}");
        3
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
    Ok(LoadOptions::from_process(
        cwd,
        m.get_one::<PathBuf>("config").cloned(),
        flags,
    ))
}

/// Loads the config, or prints every diagnostic and returns the exit code.
pub fn load_or_report(m: &ArgMatches) -> Result<Loaded, u8> {
    let options = load_options(m)?;
    load(&options).map_err(|diags| render::report(&diags))
}

fn json_flag() -> Arg {
    Arg::new("json")
        .long("json")
        .action(ArgAction::SetTrue)
        .help("Print one JSON document on stdout; diagnostics stay on stderr")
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
        .arg(json_flag())
        .args(load_args())
        .after_help(
            "Examples:\n  fast-gate config show\n  fast-gate config show --effective --json",
        )
}

fn explain_command() -> Command {
    Command::new("explain")
        .about("What a config key does, its type and its default")
        .arg(
            Arg::new("key")
                .required(true)
                .help("A dotted key, such as defaults.tier, rule.paths or target.<name>.reaches"),
        )
        .arg(json_flag())
        .after_help("Examples:\n  fast-gate config explain defaults.budget\n  fast-gate config explain target.api.covered-by")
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
        .after_help("Examples:\n  fast-gate config schema > fast-gate.schema.json")
}

pub fn run(m: &ArgMatches) -> u8 {
    match m.subcommand() {
        Some(("show", sub)) => show(sub),
        Some(("explain", sub)) => explain_key(sub),
        Some(("schema", sub)) => {
            let schema = if sub.get_flag("global") {
                fast_gate_config::schema::global()
            } else {
                fast_gate_config::schema::project()
            };
            println!("{}", pretty(&schema));
            0
        }
        _ => 2,
    }
}

fn show(m: &ArgMatches) -> u8 {
    let loaded = match load_or_report(m) {
        Ok(l) => l,
        Err(code) => return code,
    };
    render::report(&loaded.warnings);
    let rows = if m.get_flag("effective") {
        effective(&loaded)
    } else {
        set_values(&loaded)
    };
    let files: Vec<_> = loaded
        .layers
        .iter()
        .filter_map(|l| Some((layer_name(&l.kind), l.file.clone()?)))
        .collect();
    if m.get_flag("json") {
        let doc = json!({
            "schema_version": SCHEMA_VERSION,
            "root": loaded.root,
            "files": files.iter().map(|(layer, file)| json!({"layer": layer, "file": file})).collect::<Vec<_>>(),
            "values": rows,
        });
        println!("{}", pretty(&doc));
        return 0;
    }
    println!("root: {}", loaded.root.display());
    for (layer, file) in &files {
        println!("{layer:<8} {}", file.display());
    }
    println!();
    for row in &rows {
        print!("{}", row_text(row));
    }
    0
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

fn explain_key(m: &ArgMatches) -> u8 {
    let key = m.get_one::<String>("key").map_or("", String::as_str);
    let e = match explain(key) {
        Ok(e) => e,
        Err(d) => return render::report(&[d]),
    };
    if m.get_flag("json") {
        let mut doc = serde_json::to_value(&e).unwrap_or_default();
        doc["schema_version"] = json!(SCHEMA_VERSION);
        println!("{}", pretty(&doc));
    } else {
        print!("{}", explanation_text(&e));
    }
    0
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

fn pretty(v: &serde_json::Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default()
}
