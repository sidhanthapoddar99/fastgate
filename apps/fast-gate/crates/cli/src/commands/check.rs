//! `fast-gate check`: validates the config and reports every diagnostic. Exit 0 when there are
//! no errors (warnings allowed), 2 on any config error, 3 when a check could not run.

use super::load_args::{load_args, load_options};
use super::{Example, Reply, examples_help};
use clap::{ArgMatches, Command};
use fast_gate_diag::{Diagnostic, codes};
use std::path::PathBuf;

pub const EXAMPLES: &[(&str, &[Example])] = &[(
    "check",
    &[
        Example {
            run: &["check"],
            does: "Check the config found from this folder",
        },
        Example {
            run: &["check", "--config", "fast-gate.toml"],
            does: "Check one named project file",
        },
    ],
)];

pub fn command() -> Command {
    Command::new("check")
        .about("Check the config: every key, type, value and file it names")
        .args(load_args())
        .after_help(format!(
            "{}\n\nExit codes: 0 no errors (warnings allowed), 2 a config error, 3 a check could not run.",
            examples_help(EXAMPLES, "check")
        ))
}

pub fn reply(m: &ArgMatches, home: Option<PathBuf>) -> Reply {
    let (options, env_warnings) = match load_options(m, home) {
        Ok(o) => o,
        Err(diags) => return Reply::failed(diags),
    };
    let loaded = match fast_gate_config::load(&options) {
        Ok(l) => l,
        Err(diags) => {
            let mut r = Reply::failed([diags, env_warnings].concat());
            r.fields.insert("summary".into(), serde_json::Value::Null);
            return r;
        }
    };
    let model = &loaded.config.model;
    let summary = Summary {
        file: &loaded.file,
        targets: model.targets.len(),
        groups: model.groups.len(),
        rules: model.rules.len(),
    };
    let mut diagnostics = env_warnings;
    diagnostics.extend(loaded.warnings);
    // The select crate's model validation is not on `main` yet. Until `check` calls it, the
    // name and glob checks did not run, and a check that could not run never reports a pass.
    diagnostics.push(Diagnostic::error(
        &codes::config::NOT_VALIDATED,
        "the name and glob checks did not run, so the config is not known to be valid",
    ));
    let mut r = Reply {
        text: format!(
            "config read: {} targets, {} groups, {} rules, from {}\n",
            model.targets.len(),
            model.groups.len(),
            model.rules.len(),
            loaded.file.display()
        ),
        diagnostics,
        next: vec!["fast-gate config show".into()],
        ..Reply::default()
    };
    r.field("summary", &summary);
    r
}

#[derive(serde::Serialize)]
struct Summary<'a> {
    file: &'a std::path::Path,
    targets: usize,
    groups: usize,
    rules: usize,
}
