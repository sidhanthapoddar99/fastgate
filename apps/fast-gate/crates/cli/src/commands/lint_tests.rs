//! `fast-gate lint-tests`: the project's tests measured against its limits: a test too long, a
//! test file too long, a test with too much logic, waits on the real clock, and state shared
//! between parallel runs. Reads only; it reports and suggests the fix.

use super::load_args::{CONFIG_VARS, load_args};
use crate::frame::spec::{Ctx, Doc, Example, Exit, Failure, Group, Outcome, Spec};
use crate::selection;
use clap::{Arg, ArgMatches, Command};
use fast_gate_diag::{Diagnostic, ExitClass, codes::cli as cli_code, codes::lint as code};
use fast_gate_lint::{Summary, report, sarif};
use fast_gate_testcode::{Settings, run};
use std::path::PathBuf;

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
                run: "fast-gate lint-tests --changed main --threads 2 --sarif tests.sarif --config fast-gate.toml --tier heavy --budget 1m",
                does: "Only the test files changed since the merge base with main, on two threads, with a SARIF log, from a named project file",
            },
        ],
        failing: &[Example {
            run: "fast-gate lint-tests --changed no-such-ref",
            does: "Exit 2: the ref names no commit",
        }],
        related: &["check"],
        exit_codes: &[
            (0, "no finding fails: every rule passed or only warned"),
            (1, "a rule set to fail found a test over its limit"),
            (2, "a config error, an unknown ref, or no merge base"),
            (3, "git failed, or a test file could not be read whole while a rule that applies to it fails"),
        ],
        schema: Some(include_str!("../../../../schemas/commands/lint-tests.json")),
        env: None,
    }],
    env: CONFIG_VARS,
};

fn command() -> Command {
    Command::new("lint-tests")
        .about("Find tests that are too long, hold too much logic, wait on the real clock, or share state")
        .long_about(
            "Find each test by its language's own marks (Rust test attributes, pytest's test \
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
             test-shared-database, a fixed database name on a shared server. Each rule warns; a \
             project may set test-length or test-file-length to fail, while the heuristics, \
             test-logic, test-sleep, test-real-clock and the four shared-state rules, warn at \
             most. A comment `fast-gate: allow <rule> -- <reason>` on a test, or on the line \
             above a finding, allows it. Reads only: no test is changed.",
        )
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
                .value_name("FILE")
                .value_parser(clap::value_parser!(PathBuf))
                .help("Also write the findings to FILE as SARIF 2.1.0, for code scanning"),
        )
        .args(load_args())
}

fn run(_ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    let loaded = selection::load(m)?;
    let repo = fast_gate_git::Repo::open(&loaded.root)?;
    let (files, base) = match m.get_one::<String>("changed") {
        Some(reference) => {
            let changed = repo.changed(reference, |_| false)?;
            (changed.paths, Some(changed.base))
        }
        None => (repo.files()?, None),
    };
    let threads = m.get_one::<u16>("threads").map_or_else(
        || std::thread::available_parallelism().map_or(1, usize::from),
        |n| usize::from(*n),
    );
    let settings = Settings::default();
    let result = run::check(&run::Ctx {
        root: &loaded.root,
        files: &files,
        settings: &settings,
        cache: None,
        threads,
    });
    let results = [result];
    if let Some(file) = m.get_one::<PathBuf>("sarif") {
        write_sarif(file, &results)?;
    }
    let summary = Summary::of(&results);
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
    Ok(Outcome::new()
        .text(report::text(&results, "lint-tests"))
        .field("root", &loaded.root)
        .field("base", base)
        .field("summary", summary)
        .field("units", &results)
        .exit(exit)
        .diagnostics(loaded.warnings.clone())
        .diagnostics(report::problems(&results))
        .diagnostics(failed))
}

fn write_sarif(file: &PathBuf, results: &[fast_gate_lint::UnitResult]) -> Result<(), Failure> {
    let text = serde_json::to_string_pretty(&sarif::log(results)).unwrap_or_default();
    std::fs::write(file, text).map_err(|e| {
        Failure::from(Diagnostic::error(
            &cli_code::USAGE,
            format!("--sarif {} could not be written: {e}", file.display()),
        ))
    })
}
