//! Validate the config and measure its rules against the files Git tracks. Warnings allow
//! exit 0. Configuration errors exit 2. A check that could not run exits 3.

mod declared;
mod unnamed;

use super::load_args::{CONFIG_VARS, load_args, load_options};
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use crate::selection;
use clap::{ArgMatches, Command};
use fastgate_diag::Diagnostic;
use serde::Serialize;
use std::path::Path;

pub(crate) const SPEC: Spec = Spec {
    name: "check",
    group: Group::Lint,
    project: crate::frame::spec::Project::Required,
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
        schema: Some(include_str!("../../../../../schemas/commands/check.json")),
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
             tracked files. Name each project with tests that no target covers, and suggest a \
             single integration harness for Rust crates with multiple tracked test binaries.",
        )
        .args(load_args())
}

fn run(_ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    let (options, mut diagnostics) = load_options(m)?;
    let loaded = match fastgate_workspace::config::load(&options) {
        Ok(l) => l,
        Err(d) => {
            diagnostics.extend(selection::missing::name_projects(&options, d));
            return Err(Failure(diagnostics));
        }
    };
    let (tree, tracked) = selection::tree(&loaded, &loaded.compiled);
    diagnostics.extend(selection::boundaries::warnings(
        &loaded,
        &[],
        Some(&tracked),
    )?);
    diagnostics.extend(fastgate_run::verdict_cache::platform_warning(&loaded));
    Ok(check_loaded(&loaded, diagnostics, tree, &tracked))
}

pub(super) fn gate(loaded: &fastgate_workspace::config::Loaded, tracked: &[String]) -> Outcome {
    let diagnostics = selection::tree_with_tracked(loaded, &loaded.compiled, tracked);
    check_loaded(loaded, Vec::new(), diagnostics, tracked)
}

fn check_loaded(
    loaded: &fastgate_workspace::config::Loaded,
    diagnostics: Vec<Diagnostic>,
    tree: Vec<Diagnostic>,
    tracked: &[String],
) -> Outcome {
    let found = fastgate_workspace::init::scan(&loaded.root, tracked);
    let uncovered = fastgate_workspace::init::uncovered(&found, loaded);
    let (diagnostics, mut hints) = findings(loaded, diagnostics, tree, tracked);
    hints.extend(uncovered);
    let model = &loaded.config.model;
    let summary = Summary {
        file: &loaded.file,
        targets: model.targets.len(),
        groups: model.groups.len(),
        rules: model.rules.len(),
    };
    report(&summary, diagnostics, &hints)
}

/// Every diagnostic and every hint about a loaded config and the files of its project.
pub(super) fn findings(
    loaded: &fastgate_workspace::config::Loaded,
    mut diagnostics: Vec<Diagnostic>,
    tree: Vec<Diagnostic>,
    tracked: &[String],
) -> (Vec<Diagnostic>, Vec<String>) {
    let git_ok = tree
        .iter()
        .all(|note| note.severity != fastgate_diag::Severity::Error);
    diagnostics.extend(loaded.warnings.iter().cloned());
    diagnostics.extend(tree);
    if git_ok {
        diagnostics.extend(fastgate_lang_rust::cargo::readers::check(loaded, tracked));
    }
    reads_table(loaded, git_ok, tracked, &mut diagnostics);
    let mut hints = fastgate_lang_rust::cargo::hints::hints(&loaded.root, tracked);
    hints.extend(retry_hints(&loaded.config.runs));
    declared::inspect(loaded, git_ok, &mut diagnostics, &mut hints);
    hints.extend(unnamed::hint(loaded));
    (diagnostics, hints)
}

/// What does not fit in the reads table: an entry that cannot be read, a glob that matches no
/// tracked file, a program the project does not build, or a package without its own entry.
fn reads_table(
    loaded: &fastgate_workspace::config::Loaded,
    git_ok: bool,
    tracked: &[String],
    diagnostics: &mut Vec<Diagnostic>,
) {
    use fastgate_reuse::table::{Language, Table};
    let table = match Table::load(&loaded.root) {
        Ok(Some(table)) => table,
        Ok(None) => return,
        Err(faults) => return diagnostics.extend(faults),
    };
    if git_ok {
        diagnostics.extend(table.unmatched(&loaded.root, tracked));
    }
    diagnostics.extend(fastgate_run::verdict_cache::check_suite_reads(
        loaded, &table,
    ));
    if let Some(rust) = table.section(Language::Rust) {
        diagnostics.extend(fastgate_lang_rust::cargo::readers::check_table(
            loaded, rust,
        ));
    }
    if let Some(go) = table.section(Language::Go) {
        diagnostics.extend(go_table(loaded, go));
    }
}

/// What the Go language finds in the table's `[go]` section, which it is handed as plain entries.
fn go_table(
    loaded: &fastgate_workspace::config::Loaded,
    go: &fastgate_reuse::table::Section,
) -> Vec<Diagnostic> {
    use fastgate_lang_go::table::{Entry, Section, check_table};
    let entries = go.entries().iter().map(|entry| Entry {
        package: entry.program.package(),
        source: &entry.source,
    });
    let section = Section {
        file: fastgate_reuse::table::FILE,
        entries: entries.collect(),
    };
    check_table(loaded, &section)
}

fn retry_hints(
    runs: &std::collections::BTreeMap<String, fastgate_workspace::config::Run>,
) -> Vec<String> {
    runs.iter()
        .filter_map(|(target, run)| {
            let fastgate_workspace::config::RunKind::Command { argv, junit, .. } = &run.kind else {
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
