//! Validate the config and measure its rules against the files Git tracks. Warnings allow
//! exit 0. Configuration errors exit 2. A check that could not run exits 3.

mod absent;
mod compiled;
mod declared;
mod imports;
mod old_files;
mod reads;
mod rungs;
mod same;
mod steps;
mod unnamed;

use super::load_args::{CONFIG_VARS, load_args, load_options};
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use crate::selection::{self, boundaries::unowned};
use clap::{Arg, ArgMatches, Command};
use fastgate_diag::Diagnostic;
use fastgate_workspace::boundary::Tracking;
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
                does: "Check the config found from this folder, and its paths against the tracked files",
            },
            Example {
                run: "fastgate check --config .fastgate/fastgate.yaml --case-limit 1m --limit 30m",
                does: "Check one named project file, with options set over it",
            },
            Example {
                run: "fastgate check --set reserve.cpu=25% --reads api.unit",
                does: "Run `api.unit` once and name each file it opened that its pass does not count, with the line to add",
            },
        ],
        failing: &[
            Example {
                run: "fastgate check --config missing.yaml",
                does: "Exit 2: the named project file does not exist",
            },
            Example {
                run: "fastgate check --reads no-such-check",
                does: "Exit 2: no check has that name",
            },
        ],
        related: &["config show", "config schema"],
        exit_codes: &[
            (
                0,
                "no errors; warnings are allowed. With --reads, the check ran under the watch, whatever it found",
            ),
            (
                2,
                "a config error, a project outside a git work tree, or an unknown --reads check",
            ),
            (
                3,
                "a check could not run, such as git failing, or --reads could not watch the check",
            ),
        ],
        schema: Some(include_str!("../../../../../schemas/commands/check.json")),
        env: None,
    }],
    env: CONFIG_VARS,
};

fn command() -> Command {
    Command::new("check")
        .about("Check the config: every key, type, value, name and glob, and the paths against the tracked files")
        .long_about(
            "Check the config: every key, type, value, name and glob, and the paths against the \
             tracked files. Name each import by which Python, TypeScript and JavaScript tests reach \
             a file that does not count for them, with the line to write. Name each project with \
             tests that no boundary covers, and suggest a single integration harness for Rust crates \
             with multiple tracked test binaries. With \
             --reads CHECK, run that check once, fresh, under a watch of the whole checkout \
             instead, and list each file it opened that its pass does not count, with the lines to \
             add to the `reads` of the check. It stores no pass. Only Linux can watch, and a file \
             another program reads meanwhile shows up too.",
        )
        .args(load_args()).arg(crate::commands::load_args::set_arg())
        .arg(
            Arg::new("reads")
                .long("reads")
                .value_name("CHECK")
                .help("Run CHECK once and list the files it opened that its pass does not count [default: no run]"),
        )
}

fn run(ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    if let Some(target) = m.get_one::<String>("reads") {
        return reads::run(ctx, m, target);
    }
    let (options, mut diagnostics) = load_options(m)?;
    let loaded = match fastgate_workspace::config::load(&options) {
        Ok(l) => l,
        Err(d) => {
            diagnostics.extend(selection::missing::name_projects(&options, d));
            return Err(Failure(diagnostics));
        }
    };
    let (around, import_notes, rest_notes, mut hints) = check_passes(&loaded)?;
    diagnostics.extend(around);
    diagnostics.extend(fastgate_run::verdict_cache::platform_warning(&loaded));
    let every = loaded.config.runs.keys();
    diagnostics.extend(fastgate_run::verdict_cache::ctest_warning(&loaded, every));
    diagnostics.extend(import_notes);
    diagnostics.extend(rest_notes);
    hints.extend(old_files::hint(&loaded));
    let told = diagnostics.into_iter().map(not_itself).collect();
    Ok(report(&summary(&loaded), &versions(&loaded), told, &hints))
}

type CheckPasses = (
    Vec<Diagnostic>,
    Vec<Diagnostic>,
    Vec<Diagnostic>,
    Vec<String>,
);

/// Runs the independent read-only check passes in parallel once tracked files are listed,
/// keeping every diagnostic group in its exact order.
fn check_passes(loaded: &fastgate_workspace::config::Loaded) -> Result<CheckPasses, Failure> {
    let (tracked, unignored, tree_err) = match selection::tracked_files(loaded) {
        Ok((files, unignored)) => (files, unignored, None),
        Err(note) => (Vec::new(), Vec::new(), Some(*note)),
    };
    let shared_look = fastgate_run::verdict_cache::look_names(loaded).ok();
    let look_ref = shared_look.as_ref();
    std::thread::scope(|scope| {
        let imports = scope.spawn(|| imports::warnings(loaded, &tracked));
        let tree = scope.spawn(|| match tree_err {
            Some(note) => vec![note],
            None => {
                let mut notes = selection::tree_with_tracked(loaded, &loaded.compiled, &tracked);
                notes.extend(unignored);
                notes
            }
        });
        let recipes = scope.spawn(|| {
            look_ref
                .map(|look| fastgate_run::verdict_cache::check_recipes_in(loaded, look))
                .unwrap_or_default()
        });
        let scripts = scope.spawn(|| {
            look_ref
                .map(|look| fastgate_run::verdict_cache::check_scripts_in(loaded, look))
                .unwrap_or_default()
        });
        let around = boundary_notes(loaded, &tracked, look_ref)?;
        let mut rest = recipes.join().unwrap_or_default();
        rest.extend(old_files::warning(loaded));
        let script_notes = scripts.join().unwrap_or_default();
        let tree_notes = tree.join().unwrap_or_default();
        let (rest_notes, hints) = all_findings(
            loaded,
            rest,
            tree_notes,
            &tracked,
            look_ref,
            Some(script_notes),
        );
        let import_notes = imports.join().unwrap_or_default();
        Ok((around, import_notes, rest_notes, hints))
    })
}

fn boundary_notes(
    loaded: &fastgate_workspace::config::Loaded,
    tracked: &[String],
    look_ref: Option<&fastgate_run::verdict_cache::Look>,
) -> Result<Vec<Diagnostic>, Failure> {
    let repo = || fastgate_workspace::git::Repo::open_kept(&loaded.root);
    let strict_unowned = loaded.project.gate.unowned_code;
    let mut around = selection::boundaries::warnings_with_look(
        loaded,
        &[],
        Some(tracked),
        repo,
        look_ref,
        strict_unowned,
    )?;
    let new = repo().and_then(|repo| repo.first_new()).unwrap_or_default();
    let new = new.iter().map(|path| (path.as_str(), Tracking::Untracked));
    let every = tracked
        .iter()
        .map(|path| (path.as_str(), Tracking::Tracked));
    if let Some(fault) = unowned::fault_with_look(loaded, every.chain(new), look_ref) {
        around.retain(|note| note.code != fault.code);
        around.push(fault);
    }
    Ok(around)
}

/// `note` with another next command where it names this one, which is just running.
fn not_itself(note: Diagnostic) -> Diagnostic {
    match note.next_command() {
        Some("fastgate check") => {
            let explain = format!("fastgate explain {}", note.code.id);
            note.next(explain)
        }
        _ => note,
    }
}

/// The gate's own check of its config against the tracked files. `changed` are the files that it
/// answers for.
pub(super) fn gate<'a>(
    loaded: &fastgate_workspace::config::Loaded,
    tracked: &[String],
    changed: impl IntoIterator<Item = (&'a str, Tracking)>,
) -> Outcome {
    let tree = selection::tree_with_tracked(loaded, &loaded.compiled, tracked);
    let unowned = unowned::fault(loaded, changed);
    check_loaded(loaded, unowned.into_iter().collect(), tree, tracked)
}

fn check_loaded(
    loaded: &fastgate_workspace::config::Loaded,
    diagnostics: Vec<Diagnostic>,
    tree: Vec<Diagnostic>,
    tracked: &[String],
) -> Outcome {
    let shared_look = fastgate_run::verdict_cache::look_names(loaded).ok();
    let (diagnostics, hints) = all_findings(
        loaded,
        diagnostics,
        tree,
        tracked,
        shared_look.as_ref(),
        None,
    );
    report(&summary(loaded), &versions(loaded), diagnostics, &hints)
}

/// The findings, with a hint for each project whose tests no boundary covers.
fn all_findings(
    loaded: &fastgate_workspace::config::Loaded,
    diagnostics: Vec<Diagnostic>,
    tree: Vec<Diagnostic>,
    tracked: &[String],
    look: Option<&fastgate_run::verdict_cache::Look>,
    precomputed_scripts: Option<Vec<Diagnostic>>,
) -> (Vec<Diagnostic>, Vec<String>) {
    let found = fastgate_workspace::init::scan(&loaded.root, tracked);
    let uncovered = fastgate_workspace::init::uncovered(&found, loaded);
    let (diagnostics, mut hints) = findings_with_look(
        loaded,
        diagnostics,
        tree,
        tracked,
        look,
        precomputed_scripts,
    );
    hints.extend(uncovered);
    (diagnostics, hints)
}

/// The release the config was written for, this fastgate's and the oldest config it reads.
fn versions(loaded: &fastgate_workspace::config::Loaded) -> Versions<'_> {
    Versions {
        written_for: loaded.written_for(),
        running: crate::version::read(),
        reads_from: loaded.reads_from(),
    }
}

/// What the config holds.
fn summary(loaded: &fastgate_workspace::config::Loaded) -> Summary<'_> {
    let model = &loaded.config.model;
    Summary {
        file: &loaded.file,
        boundaries: loaded.project.boundary.len(),
        targets: model.targets.len(),
        groups: model.groups.len(),
        rules: model.rules.len(),
    }
}

/// Every diagnostic and every hint about a loaded config and the files of its project.
pub(super) fn findings(
    loaded: &fastgate_workspace::config::Loaded,
    diagnostics: Vec<Diagnostic>,
    tree: Vec<Diagnostic>,
    tracked: &[String],
) -> (Vec<Diagnostic>, Vec<String>) {
    let shared_look = fastgate_run::verdict_cache::look_names(loaded).ok();
    findings_with_look(
        loaded,
        diagnostics,
        tree,
        tracked,
        shared_look.as_ref(),
        None,
    )
}

fn findings_with_look(
    loaded: &fastgate_workspace::config::Loaded,
    mut diagnostics: Vec<Diagnostic>,
    tree: Vec<Diagnostic>,
    tracked: &[String],
    look: Option<&fastgate_run::verdict_cache::Look>,
    precomputed_scripts: Option<Vec<Diagnostic>>,
) -> (Vec<Diagnostic>, Vec<String>) {
    let git_ok = tree
        .iter()
        .all(|note| note.severity != fastgate_diag::Severity::Error);
    diagnostics.extend(loaded.warnings.iter().cloned());
    diagnostics.extend(tree);
    if git_ok {
        diagnostics.extend(fastgate_lang_rust::cargo::readers::check(loaded, tracked));
    }
    diagnostics.extend(fastgate_run::verdict_cache::check_data_names(loaded));
    diagnostics.extend(fastgate_run::verdict_cache::check_resource_inputs(loaded));
    diagnostics.extend(fastgate_run::session::check_programs(loaded));
    if let Some(script_notes) = precomputed_scripts {
        diagnostics.extend(script_notes);
    } else if let Some(look) = look {
        diagnostics.extend(fastgate_run::verdict_cache::check_scripts_in(loaded, look));
    }
    reads_table(loaded, git_ok, tracked, &mut diagnostics);
    diagnostics.extend(same::warnings(loaded));
    diagnostics.extend(compiled::warnings(loaded));
    diagnostics.extend(rungs::warnings(loaded, tracked));
    diagnostics.extend(rungs::stale_waivers(loaded, tracked));
    let mut hints = fastgate_lang_rust::cargo::hints::hints(&loaded.root, tracked);
    hints.extend(fastgate_lang_rust::builds::outside::hints(
        &loaded.root,
        &loaded.config.runs,
    ));
    hints.extend(absent::hints(loaded));
    hints.extend(retry_hints(&loaded.config.runs));
    declared::inspect(loaded, git_ok, &mut diagnostics, &mut hints);
    hints.extend(steps::hints(loaded, tracked));
    let runs = loaded.config.runs.keys().map(String::as_str);
    hints.extend(super::recipes::always(loaded, runs));
    if let Some(look) = look {
        hints.extend(fastgate_run::verdict_cache::trusted_reads_in(loaded, look));
    }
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
                "check `{target}` enables retries with `{flag}`. {advice}"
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

fn report(
    summary: &Summary<'_>,
    versions: &Versions<'_>,
    diagnostics: Vec<Diagnostic>,
    hints: &[String],
) -> Outcome {
    let count =
        |n: usize, one: &str, more: &str| format!("{n} {}", if n == 1 { one } else { more });
    let mut text = format!(
        "config read: {}, {}, from {}\n",
        count(summary.boundaries, "boundary", "boundaries"),
        count(summary.targets, "check", "checks"),
        summary.file.display()
    );
    let written = versions
        .written_for
        .map_or_else(|| "no min-version".to_owned(), |v| format!("fastgate {v}"));
    let running = versions.running.map_or_else(
        || "a fastgate of unknown version".to_owned(),
        |v| format!("fastgate {v}"),
    );
    text.push_str(&format!(
        "config written for {written}; this is {running}, which reads configs from {} on\n",
        versions.reads_from
    ));
    for hint in hints {
        text.push_str("hint: ");
        text.push_str(hint);
        text.push('\n');
    }
    let outcome = Outcome::new()
        .text(text)
        .field("summary", summary)
        .field("versions", versions)
        .diagnostics(diagnostics)
        .next("fastgate config show");
    if hints.is_empty() {
        outcome
    } else {
        outcome.field("hints", hints)
    }
}

#[derive(Serialize)]
struct Versions<'a> {
    written_for: Option<&'a str>,
    running: Option<&'a str>,
    reads_from: &'a str,
}

#[derive(Serialize)]
struct Summary<'a> {
    file: &'a Path,
    #[serde(skip)]
    boundaries: usize,
    targets: usize,
    groups: usize,
    rules: usize,
}
