//! The `fast-gate` binary: its commands, help, JSON output and exit codes.

mod commands;
mod render;

use clap::{Arg, ArgAction, Command};
use commands::Reply;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::ExitCode;

fn command() -> Command {
    Command::new("fast-gate")
        .version(env!("CARGO_PKG_VERSION"))
        .about("Selects, builds, tests, lints and caches for every major language.")
        .subcommand_required(true)
        .arg(
            Arg::new("json")
                .long("json")
                .global(true)
                .action(ArgAction::SetTrue)
                .help("Print one JSON document on stdout; diagnostics go into it"),
        )
        .subcommand(commands::check::command())
        .subcommand(commands::config::command())
}

/// fast-gate's home: `FASTGATE_HOME`, else `~/.fastgate`.
fn home() -> Option<PathBuf> {
    std::env::var_os("FASTGATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".fastgate")))
}

fn main() -> ExitCode {
    let matches = command().get_matches();
    let (name, reply) = match matches.subcommand() {
        Some(("check", m)) => ("check".to_owned(), commands::check::reply(m, home())),
        Some(("config", m)) => (
            format!("config {}", m.subcommand_name().unwrap_or_default()),
            commands::config::reply(m, home()),
        ),
        _ => return ExitCode::from(2),
    };
    let code = reply.exit_code();
    if matches.get_flag("json") {
        println!("{}", document(&name, code, reply));
    } else {
        render::report(&reply.diagnostics);
        print!("{}", reply.text);
    }
    ExitCode::from(code)
}

/// `{schema_version, command, ok, exit_code, diagnostics, next, ...fields}`.
fn document(name: &str, code: u8, mut reply: Reply) -> String {
    // A diagnostic's path renders lossily, so the error still reaches the reader.
    for d in &mut reply.diagnostics {
        if let Some(loc) = &mut d.location
            && loc.file.to_str().is_none()
        {
            loc.file = loc.file.to_string_lossy().into_owned().into();
        }
    }
    let mut doc = json!({
        "schema_version": 1,
        "command": name,
        "ok": code == 0,
        "exit_code": code,
        "diagnostics": reply.diagnostics,
        "next": reply.next,
    });
    if let Value::Object(map) = &mut doc {
        map.extend(reply.fields);
    }
    serde_json::to_string_pretty(&doc).unwrap_or_default()
}
