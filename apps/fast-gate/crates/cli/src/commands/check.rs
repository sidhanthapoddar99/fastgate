//! `fast-gate check`: validates the config and prints every diagnostic. Exit 0 when there are
//! no errors (warnings allowed), 2 on any config error.

use crate::commands::config::{load_args, load_options};
use crate::render;
use clap::{Arg, ArgAction, ArgMatches, Command};
use fast_gate_diag::Diagnostic;
use serde_json::json;

pub fn command() -> Command {
    Command::new("check")
        .about("Check the config: every key, type, value and file it names")
        .arg(
            Arg::new("json")
                .long("json")
                .action(ArgAction::SetTrue)
                .help("Print one JSON document on stdout with every diagnostic"),
        )
        .args(load_args())
        .after_help("Exit codes: 0 no errors (warnings allowed), 2 a config error.\n\nExamples:\n  fast-gate check\n  fast-gate check --json")
}

pub fn run(m: &ArgMatches) -> u8 {
    let options = match load_options(m) {
        Ok(o) => o,
        Err(code) => return code,
    };
    let (summary, diags) = match fast_gate_config::load(&options) {
        Ok(loaded) => {
            let model = &loaded.config.model;
            let summary = format!(
                "{} targets, {} groups, {} rules, from {}",
                model.targets.len(),
                model.groups.len(),
                model.rules.len(),
                loaded.file.display()
            );
            (Some(summary), loaded.warnings)
        }
        Err(diags) => (None, diags),
    };
    let code = fast_gate_diag::exit_code(&diags);
    if m.get_flag("json") {
        print_json(code, summary.as_deref(), &diags);
    } else {
        render::report(&diags);
        match summary {
            Some(s) if code == 0 => println!("config ok: {s}"),
            _ => eprintln!("config has {} error(s)", errors(&diags)),
        }
    }
    code
}

fn errors(diags: &[Diagnostic]) -> usize {
    diags
        .iter()
        .filter(|d| d.severity == fast_gate_diag::Severity::Error)
        .count()
}

fn print_json(code: u8, summary: Option<&str>, diags: &[Diagnostic]) {
    let doc = json!({
        "schema_version": 1,
        "ok": code == 0,
        "summary": summary,
        "diagnostics": diags,
    });
    println!("{}", serde_json::to_string_pretty(&doc).unwrap_or_default());
}
