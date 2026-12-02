//! `fastgate check`: validates the config, measures its rules against the files git tracks, checks
//! the nextest config each nextest target runs under, and reports every diagnostic. Exit 0 when there are no errors (warnings allowed), 2 on any config
//! error, 3 when a check could not run.

mod cache;
mod rust;

use super::load_args::{CONFIG_VARS, load_args, load_options};
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use crate::selection;
use clap::{ArgMatches, Command};
use fastgate_diag::Diagnostic;
use serde::Serialize;
use std::path::Path;

pub const SPEC: Spec = Spec {
    name: "check",
    group: Group::Lint,
    command,
    run,
    docs: &[Doc {
        path: "check",
        examples: &[
            Example {
                run: "fastgate check",
                does: "Check the config found from this folder, and its rules against the tracked files",
            },
            Example {
                run: "fastgate check --config fastgate.toml --tier heavy --budget 1m",
                does: "Check one named project file, with options set over it",
            },
        ],
        failing: &[Example {
            run: "fastgate check --config missing.toml",
            does: "Exit 2: the named project file does not exist",
        }],
        related: &["config show", "config schema"],
        exit_codes: &[
            (0, "no errors; warnings are allowed"),
            (2, "a config error, or a project outside a git work tree"),
            (3, "a check could not run, such as git failing"),
        ],
        schema: Some(include_str!("../../../../schemas/commands/check.json")),
        env: None,
        wrapper: false,
    }],
    env: CONFIG_VARS,
};

fn command() -> Command {
    Command::new("check")
        .about("Check the config: every key, type, value, name and glob, and the rules against the tracked files")
        .long_about(
            "Check the config: every key, type, value, name and glob, and the rules against the \
             tracked files. For each nextest target, also check the project's \
             `.config/nextest.toml`: it may not define fastgate's own profile, let a slow case \
             pass, or allow a case more than three times its budget, and wrapper scripts need its \
             `experimental` line. Suggest a single integration harness for Rust crates with \
             multiple tracked test binaries.",
        )
        .args(load_args())
}

fn run(_ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    let (options, mut diagnostics) = load_options(m)?;
    let loaded = match fastgate_config::load(&options) {
        Ok(l) => l,
        Err(d) => {
            diagnostics.extend(d);
            return Err(Failure(diagnostics));
        }
    };
    let (tree, tracked) = selection::tree(&loaded, &loaded.compiled);
    Ok(check_loaded(&loaded, diagnostics, tree, &tracked))
}

pub(super) fn gate(loaded: &fastgate_config::Loaded, tracked: &[String]) -> Outcome {
    let diagnostics = selection::tree_with_tracked(loaded, &loaded.compiled, tracked);
    check_loaded(loaded, Vec::new(), diagnostics, tracked)
}

fn check_loaded(
    loaded: &fastgate_config::Loaded,
    mut diagnostics: Vec<Diagnostic>,
    tree: Vec<Diagnostic>,
    tracked: &[String],
) -> Outcome {
    let model = &loaded.config.model;
    let summary = Summary {
        file: &loaded.file,
        targets: model.targets.len(),
        groups: model.groups.len(),
        rules: model.rules.len(),
    };
    let git_ok = tree
        .iter()
        .all(|note| note.severity != fastgate_diag::Severity::Error);
    diagnostics.extend(loaded.warnings.iter().cloned());
    diagnostics.extend(tree);
    diagnostics.extend(fastgate_run::nextest::check::targets(
        &loaded.root,
        &loaded.config.runs,
    ));
    diagnostics.extend(match super::audit::check(loaded) {
        Ok(found) => found,
        Err(Failure(found)) => found,
    });
    let mut hints = rust::hints(&loaded.root, tracked);
    hints.extend(retry_hints(&loaded.config.runs));
    cache::inspect(loaded, git_ok, &mut diagnostics, &mut hints);
    report(&summary, diagnostics, &hints)
}

fn retry_hints(runs: &std::collections::BTreeMap<String, fastgate_config::Run>) -> Vec<String> {
    runs.iter()
        .filter_map(|(target, run)| {
            let fastgate_config::RunKind::Command { argv, junit, .. } = &run.kind else {
                return None;
            };
            let flag = enabled_retry_flag(argv)?;
            let advice = if *junit {
                "Use a JUnit reporter that records retries for every passing case."
            } else {
                "Use retry-aware JUnit reporting to detect a case that passes on a retry."
            };
            Some(format!(
                "target `{target}` enables retries with `{flag}`. {advice}"
            ))
        })
        .collect()
}

fn enabled_retry_flag(argv: &[String]) -> Option<&str> {
    let mut args = argv.iter().skip(1).peekable();
    while let Some(arg) = args.next() {
        if arg == "--" {
            return None;
        }
        let (flag, value) = arg
            .split_once('=')
            .unwrap_or((arg, args.peek().map_or("", |next| next.as_str())));
        if matches!(
            flag,
            "--reruns" | "--retry" | "--retries" | "--force-reruns"
        ) && value.parse::<u32>().is_ok_and(|n| n > 0)
        {
            return Some(flag);
        }
    }
    None
}

fn report(summary: &Summary<'_>, diagnostics: Vec<Diagnostic>, hints: &[String]) -> Outcome {
    let mut text = format!(
        "config read: {} targets, {} groups, {} rules, from {}\n",
        summary.targets,
        summary.groups,
        summary.rules,
        summary.file.display()
    );
    for hint in hints {
        text.push_str("hint: ");
        text.push_str(hint);
        text.push('\n');
    }
    let outcome = Outcome::new()
        .text(text)
        .field("summary", summary)
        .diagnostics(diagnostics)
        .next("fastgate config show");
    if hints.is_empty() {
        outcome
    } else {
        outcome.field("hints", hints)
    }
}

#[derive(Serialize)]
struct Summary<'a> {
    file: &'a Path,
    targets: usize,
    groups: usize,
    rules: usize,
}
