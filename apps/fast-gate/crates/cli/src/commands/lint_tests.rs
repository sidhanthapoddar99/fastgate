//! `fast-gate lint-tests`: the project's tests measured against its limits: a test too long, a
//! test file too long, a test with too much logic, waits on the real clock, and state shared
//! between parallel runs. Reads only; it reports and suggests the fix.

use super::load_args::{CONFIG_VARS, load_args};
use crate::frame::spec::{Ctx, Doc, Example, Exit, Failure, Group, Outcome, Spec};
use crate::selection;
use clap::{Arg, ArgAction, ArgMatches, Command};
use fast_gate_diag::{Diagnostic, ExitClass, codes::cli as cli_code, codes::lint as code};
use fast_gate_findings::{Summary, report, sarif};
use fast_gate_git::Repo;
use fast_gate_home::{Home, ProjectId};
use fast_gate_testcode::{Settings, run};
use std::path::{Path, PathBuf};

pub const SPEC: Spec = Spec {
    name: "lint-tests",
    group: Group::Lint,
    command,
    run,
    docs: &[Doc {
        path: "lint-tests",
        examples: &[
            Example {
                run: "fast-gate lint-tests",
                does: "Every test in the project against the rules: length, logic, real waits and shared state",
            },
            Example {
                run: "fast-gate lint-tests --changed main --threads 2 --sarif --config fast-gate.toml --tier heavy --budget 1m",
                does: "Only the test files changed since the merge base with main, on two threads, with a SARIF log, from a named project file",
            },
        ],
        failing: &[Example {
            run: "fast-gate lint-tests --changed no-such-ref",
            does: "Exit 2: the ref names no commit",
        }],
        related: &["check"],
        exit_codes: &[
            (0, "the scan finished; findings warn"),
            (2, "a config error, an unknown ref, or no merge base"),
            (
                3,
                "git failed, a test file could not be read, or the SARIF log could not be written",
            ),
        ],
        schema: Some(include_str!("../../../../schemas/commands/lint-tests.json")),
        env: None,
        wrapper: false,
    }],
    env: CONFIG_VARS,
};

/// The command's long help: what each rule finds and its default limit.
const ABOUT: &str = "Find each test by its language's own marks (Rust test attributes, pytest's test \
    functions and Test classes, bun's and vitest's test and it calls) and check its \
    rules: test-length, a test's lines of code with literal data apart (40); \
    test-file-length, a test file's or a Rust test module's lines of code (500); \
    test-logic, a test's cyclomatic (10) and cognitive (15) complexity; test-sleep, a \
    fixed sleep in test code; test-real-clock, an assertion that real time passed. Each \
    wait finding names the fake clock or the wait to use instead, and a wait a fake \
    clock in force already makes free is not reported. Four rules find state that \
    breaks parallel runs and many worktrees: test-fixed-port, a literal port bound or \
    connected to; test-shared-path, a file written at a fixed path outside a temporary \
    folder; test-global-env, an environment change nothing restores; \
    test-shared-database, a fixed database name on a shared server. All rules warn at most. A comment `fast-gate: allow <rule> -- <reason>` on a test, or on the line \
    above a finding, allows it. Reads only: no test is changed.";

fn command() -> Command {
    Command::new("lint-tests")
        .about("Find tests that are too long, hold too much logic, wait on the real clock, or share state")
        .long_about(ABOUT)
        .arg(
            Arg::new("changed")
                .long("changed")
                .value_name("REF")
                .help("Check only the test files changed since the merge base of REF and HEAD, committed or not [default: every file]"),
        )
        .arg(
            Arg::new("threads")
                .long("threads")
                .value_name("N")
                .value_parser(clap::value_parser!(u16).range(1..))
                .help("Files read side by side [default: the cores this process may use]"),
        )
        .arg(
            Arg::new("sarif")
                .long("sarif")
                .action(ArgAction::SetTrue)
                .help("Write a SARIF 2.1.0 report in this run's folder and print its path"),
        )
        .args(load_args())
}

fn run(_ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    let loaded = selection::load(m)?;
    let repo = Repo::open(&loaded.root)?;
    let (files, base) = match m.get_one::<String>("changed") {
        Some(reference) => {
            let changed = repo.changed(reference, |_| false)?;
            (repo.on_disk(changed.paths)?, Some(changed.base))
        }
        None => (repo.files()?, None),
    };
    let threads = m.get_one::<u16>("threads").map_or_else(
        || std::thread::available_parallelism().map_or(1, usize::from),
        |n| usize::from(*n),
    );
    let mut result = run::check(&run::Ctx {
        root: &loaded.root,
        files: &files,
        settings: &Settings::default(),
        threads,
    });
    result.version = Some(env!("CARGO_PKG_VERSION").to_owned());
    let results = [result];
    let (sarif_path, warnings) = if m.get_flag("sarif") {
        let home = Home::open(&fast_gate_home::locate()?)?;
        let project = match &loaded.config.project_id {
            Some(id) => ProjectId::explicit(id)?,
            None => ProjectId::from_git_common_dir(&repo.common_dir()?),
        };
        (
            Some(write_sarif(&home, &project, &results)?),
            home.warnings().to_vec(),
        )
    } else {
        (None, Vec::new())
    };
    Ok(outcome(&results, sarif_path.as_deref())
        .field("root", &loaded.root)
        .field("base", base)
        .diagnostics(report::problems(&results))
        .diagnostics(loaded.warnings)
        .diagnostics(warnings))
}

/// The run's text, summary and exit: failed on an error finding, could not run on a stopping
/// problem.
fn outcome(results: &[fast_gate_findings::UnitResult], sarif: Option<&Path>) -> Outcome {
    let summary = Summary::of(results);
    let exit = match summary.exit() {
        None => Exit::Passed,
        Some(ExitClass::Failed) => Exit::Failed,
        Some(_) => Exit::CouldNotRun,
    };
    let failed = (summary.errors > 0).then(|| {
        Diagnostic::error(
            &code::TEST_FINDINGS,
            format!("{} finding(s) of a rule set to fail", summary.errors),
        )
    });
    let mut text = report::text(results, "lint-tests");
    if let Some(path) = sarif {
        text.push_str(&format!("SARIF report: {}\n", path.display()));
    }
    let outcome = Outcome::new()
        .text(text)
        .field("summary", summary)
        .field("units", results)
        .exit(exit)
        .diagnostics(failed);
    match sarif {
        Some(path) => outcome.field("sarif", path),
        None => outcome,
    }
}

/// Publish once into the fresh run folder and keep it for the caller.
fn write_sarif(
    home: &Home,
    project: &ProjectId,
    results: &[fast_gate_findings::UnitResult],
) -> Result<PathBuf, Failure> {
    let dir = home.run_dir(project)?;
    let path = dir.path().join("lint-tests.sarif");
    let failed = |why| {
        Failure::from(Diagnostic::error(
            &cli_code::OUTPUT,
            format!("the SARIF report could not be written: {why}"),
        ))
    };
    if path.to_str().is_none() {
        return Err(failed("the run path is not UTF-8".into()));
    }
    let text =
        serde_json::to_vec_pretty(&sarif::log(results)).map_err(|e| failed(e.to_string()))?;
    let (created, _) = fast_gate_home::atomic::create_new(&path, &text)?;
    if !created {
        return Err(failed("the report already exists".into()));
    }
    let _ = dir.keep();
    Ok(path)
}
