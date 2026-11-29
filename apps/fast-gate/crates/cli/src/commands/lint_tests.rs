//! `fast-gate lint-tests`: the project's tests measured against its limits: a test too long, a
//! test file too long, a test with too much logic, waits on the real clock, and state shared
//! between parallel runs. Reads only; it reports and suggests the fix.

use super::load_args::{CONFIG_VARS, load_args};
use crate::frame::spec::{Ctx, Doc, Example, Exit, Failure, Group, Outcome, Spec};
use crate::selection;
use clap::{Arg, ArgMatches, Command};
use fast_gate_diag::{Diagnostic, ExitClass, codes::cli as cli_code, codes::lint as code};
use fast_gate_findings::{Summary, report, sarif};
use fast_gate_git::Repo;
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
            (0, "the scan finished; findings warn"),
            (
                2,
                "a config error, an unknown ref, no merge base, or a refused SARIF destination",
            ),
            (
                3,
                "git failed, a test file could not be read, or the SARIF log could not be written",
            ),
        ],
        schema: Some(include_str!("../../../../schemas/commands/lint-tests.json")),
        env: None,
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
                .value_name("FILE")
                .value_parser(clap::value_parser!(PathBuf))
                .help("Also write the findings to FILE as SARIF 2.1.0, for code scanning"),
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
    let sarif = m.get_one::<PathBuf>("sarif");
    let config = loaded
        .layers
        .iter()
        .filter_map(|layer| layer.file.as_deref())
        .collect::<Vec<_>>();
    if let Some(output) = sarif {
        let destination = refuse_input_destination(
            output,
            &loaded.root,
            &repo,
            base.as_deref(),
            &files,
            &config,
        )?;
        existing_report(&destination)?;
    }
    let threads = m.get_one::<u16>("threads").map_or_else(
        || std::thread::available_parallelism().map_or(1, usize::from),
        |n| usize::from(*n),
    );
    let checked = check_and_report(&loaded.root, &files, &Settings::default(), threads)?;
    if let Some(output) = sarif {
        let destination = refuse_input_destination(
            output,
            &loaded.root,
            &repo,
            base.as_deref(),
            &files,
            &config,
        )?;
        write_sarif(&destination, &checked.1)?;
    }
    Ok(checked
        .0
        .field("root", &loaded.root)
        .field("base", base)
        .diagnostics(loaded.warnings.clone()))
}

/// Runs the check and maps its evidence to the command's outcome in both output modes.
fn check_and_report(
    root: &Path,
    files: &[String],
    settings: &Settings,
    threads: usize,
) -> Result<(Outcome, [fast_gate_findings::UnitResult; 1]), Failure> {
    let result = run::check(&run::Ctx {
        root,
        files,
        settings,
        threads,
    });
    let results = [result];
    let doc = outcome(&results).diagnostics(report::problems(&results));
    Ok((doc, results))
}

/// The run's text, summary and exit: failed on an error finding, could not run on a stopping
/// problem.
fn outcome(results: &[fast_gate_findings::UnitResult]) -> Outcome {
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
    Outcome::new()
        .text(report::text(results, "lint-tests"))
        .field("summary", summary)
        .field("units", results)
        .exit(exit)
        .diagnostics(failed)
}

/// Resolve the output parent and refuse project source names before publication.
fn refuse_input_destination(
    file: &Path,
    root: &Path,
    repo: &Repo,
    base: Option<&str>,
    files: &[String],
    config: &[&Path],
) -> Result<PathBuf, Failure> {
    let failed = |why: &str| refused_destination(file, why);
    let parent = file
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .canonicalize()
        .map_err(|_| failed("has an unverified parent directory"))?;
    let full = parent.join(file.file_name().ok_or_else(|| failed("has no filename"))?);
    if repo.is_administration_path(&full)? {
        return Err(failed("names a Git administration path"));
    }
    let root = root
        .canonicalize()
        .map_err(|_| failed("could not be compared to the project root"))?;
    if let Ok(relative) = full.strip_prefix(&root) {
        let relative = relative
            .to_str()
            .ok_or_else(|| failed("has an unverifiable project name"))?;
        if repo
            .protected_paths(base)?
            .binary_search_by(|p| p.as_str().cmp(relative))
            .is_ok()
        {
            return Err(failed("names a check input or tracked project path"));
        }
    }
    let input = files
        .iter()
        .filter(|path| {
            fast_gate_testcode::Lang::of(path).is_some_and(|lang| lang.is_test_code(path))
        })
        .any(|path| {
            root.join(path) == full || root.join(path).canonicalize().ok().as_ref() == Some(&full)
        });
    if input
        || config
            .iter()
            .any(|path| **path == full || path.canonicalize().ok().as_ref() == Some(&full))
    {
        return Err(failed("names a check input"));
    }
    Ok(full)
}

fn refused_destination(file: &Path, why: &str) -> Failure {
    Failure::from(Diagnostic::error(
        &cli_code::SARIF_DESTINATION,
        format!("--sarif {} {why}", file.display()),
    ))
}

fn existing_report(file: &Path) -> Result<bool, Failure> {
    let refusal = || {
        refused_destination(
            file,
            "must be absent or a regular fast-gate test-code SARIF report",
        )
    };
    if !fast_gate_home::regular::absent_or_regular(file).map_err(|_| refusal())? {
        return Ok(false);
    }
    match fast_gate_home::regular::open(file) {
        Ok(None) => Ok(false),
        Ok(Some(report))
            if sarif::is_log_for(std::io::BufReader::new(&report), run::UNIT, run::TOOL) =>
        {
            Ok(true)
        }
        _ => Err(refusal()),
    }
}

/// Writes the log whole or not at all, so a reader never takes part of one for the run.
fn write_sarif(file: &Path, results: &[fast_gate_findings::UnitResult]) -> Result<(), Failure> {
    let failed = |why: String| {
        let cause = format!("--sarif {} could not be written: {why}", file.display());
        Failure::from(Diagnostic::error(&cli_code::OUTPUT, cause))
    };
    let text =
        serde_json::to_vec_pretty(&sarif::log(results)).map_err(|e| failed(e.to_string()))?;
    if existing_report(file)? {
        let _ = fast_gate_home::atomic::write(file, &text).map_err(|d| failed(d.cause.clone()))?;
    } else {
        let (created, _) =
            fast_gate_home::atomic::create_new(file, &text).map_err(|d| failed(d.cause.clone()))?;
        if !created {
            return Err(refused_destination(file, "appeared before publication"));
        }
    }
    Ok(())
}
