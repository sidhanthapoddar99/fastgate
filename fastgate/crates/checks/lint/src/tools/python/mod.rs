//! Ruff, mypy and ty: their command lines, exit codes, version records, config files, launch
//! inputs, report readers and the whole-unit checks of the two type checkers.

pub(crate) mod configs;
pub(crate) mod launch;
pub(crate) mod mypy;
pub(crate) mod mypy_cache;
pub(crate) mod parse;
pub(crate) mod settings;
pub(crate) mod ty;

use crate::inputs;
use crate::run::{Ctx, invoke};
use crate::tool::Exit;
use crate::tools::ThreadLimit;
use fastgate_diag::findings::finding::Place;
use fastgate_workspace::check::{Mode, Tool, Unit};
use std::path::Path;
use std::process::Command;

#[cfg(unix)]
const MYPY_NULL_CACHE: &str = "--cache-dir=/dev/null";
#[cfg(windows)]
const MYPY_NULL_CACHE: &str = "--cache-dir=NUL";

/// The names that decide how these tools resolve their inputs.
pub(crate) const RESOLUTION_NAMES: &[&str] =
    &["pyproject.toml", "setup.cfg", "mypy.ini", ".mypy.ini"];

/// The variables removed from every tool's environment. Ruff would write its report to the file
/// the first names instead of to stdout, and mypy would put its cache in the folder the second
/// names, whatever its arguments say.
pub(crate) const REMOVED_ENV: &[&str] = &["RUFF_OUTPUT_FILE", "MYPY_CACHE_DIR"];

/// The words before and after the project's arguments.
pub(crate) fn command(
    tool: Tool,
    mode: Mode,
) -> Option<(&'static [&'static str], &'static [&'static str])> {
    Some(match (tool, mode) {
        (Tool::Ruff, Mode::Check) => (
            &["check", "--output-format", "json", "--verbose"],
            &["--no-fix", "--no-fix-only", "--no-cache", "--force-exclude"],
        ),
        (Tool::Ruff, Mode::Fix) => (
            &["check", "--output-format", "json", "--verbose"],
            &[
                "--fix",
                "--no-unsafe-fixes",
                "--no-fix-only",
                "--force-exclude",
                "--no-cache",
            ],
        ),
        (Tool::Ruff, Mode::FixUnsafe) => (
            &["check", "--output-format", "json", "--verbose"],
            &[
                "--fix",
                "--unsafe-fixes",
                "--no-fix-only",
                "--force-exclude",
                "--no-cache",
            ],
        ),
        (Tool::Ty, _) => (
            &[
                "check",
                "--output-format",
                "sarif",
                "--no-progress",
                "--color",
                "never",
                "-vv",
            ],
            &["--error-on-warning"],
        ),
        (Tool::Mypy, _) => (
            &["-O", "json", "-v"],
            &["--no-incremental", MYPY_NULL_CACHE, "--junit-xml="],
        ),
        _ => return None,
    })
}

/// The thread limit `n` as words and variables.
pub(crate) fn thread_limit(tool: Tool, n: &str) -> Option<ThreadLimit> {
    match tool {
        // Ruff has no thread flag; its thread pool reads this variable.
        Tool::Ruff => Some((
            Vec::new(),
            vec![("RAYON_NUM_THREADS".to_owned(), n.to_owned())],
        )),
        Tool::Ty => Some((
            Vec::new(),
            vec![("TY_MAX_PARALLELISM".to_owned(), n.to_owned())],
        )),
        Tool::Mypy => Some((Vec::new(), Vec::new())),
        _ => None,
    }
}

/// What a nonzero exit code means.
///
/// - Ruff: 1 violations, 2 abnormal end (a bad config or argument).
/// - mypy: 1 errors, 2 a blocking error such as a syntax error, still reported.
/// - ty: 1 diagnostics.
pub(crate) fn exit(tool: Tool, mode: Mode, code: i32) -> Option<Exit> {
    Some(match (tool, mode, code) {
        (Tool::Ruff | Tool::Ty, Mode::Check, 1) => Exit::Findings,
        (Tool::Mypy, Mode::Check, 1 | 2) => Exit::Findings,
        // Fixing reports what is left, and exits 1 when something is.
        (Tool::Ruff, Mode::Fix | Mode::FixUnsafe, 1) => Exit::Findings,
        (Tool::Ruff | Tool::Mypy | Tool::Ty, _, _) => Exit::Other,
        _ => return None,
    })
}

/// The version in the tool's one line: `ruff 0.17.6`, `ty 0.0.1` or `mypy 2.4.1 (compiled: yes)`.
pub(crate) fn version(tool: Tool, line: &str) -> Option<&str> {
    match tool {
        Tool::Ruff => line.strip_prefix("ruff "),
        Tool::Ty => line.strip_prefix("ty "),
        Tool::Mypy => line.strip_prefix("mypy ").map(|r| {
            r.strip_suffix(" (compiled: yes)")
                .or_else(|| r.strip_suffix(" (compiled: no)"))
                .unwrap_or(r)
        }),
        _ => None,
    }
}

/// ty's command always uses `--error-on-warning`, so any warning fails its check.
pub(crate) fn warning_limit(tool: Tool) -> Option<usize> {
    (tool == Tool::Ty).then_some(0)
}

/// The run-wide error a tool gives for warnings past its limit, in its own words.
pub(crate) fn over_limit(tool: Tool, warned: usize) -> Option<String> {
    (tool == Tool::Ty).then(|| format!("{warned} ty warning(s) fail this check"))
}

/// Whether the tool writes its progress or inventory to stderr.
pub(crate) fn reports_on_stderr(tool: Tool) -> bool {
    matches!(tool, Tool::Mypy | Tool::Ruff | Tool::Ty)
}

/// Whether the tool reads the project's other files besides the ones it checks.
pub(crate) fn reads_project_files(tool: Tool) -> bool {
    matches!(tool, Tool::Mypy | Tool::Ty)
}

/// Whether the tool checks a whole program, so a changed file can change any finding.
pub(crate) fn checks_whole_program(tool: Tool) -> bool {
    matches!(tool, Tool::Mypy | Tool::Ty)
}

/// Whether the tool runs on one thread, so its lane gives it one.
pub(crate) fn single_threaded(tool: Tool) -> bool {
    tool == Tool::Mypy
}

/// The variables the tool's process gets besides the thread limit.
pub(crate) fn environment(command: &mut Command, tool: Tool, _ctx: &Ctx<'_>) {
    match tool {
        Tool::Mypy => {
            command.env("PYTHONDONTWRITEBYTECODE", "1");
        }
        Tool::Ty => {
            command
                .env_remove("TY_LOG")
                .env_remove("TY_LOG_PROFILE")
                .env_remove("TY_CONFIG_FILE")
                .env_remove("RAYON_NUM_THREADS")
                .env("TY_UV", "off");
        }
        _ => {}
    }
}

/// Whether a lister's whole output says it found no file to list, which is not a fault.
pub(crate) fn quiet_empty_listing(tool: Tool, stdout: &str, stderr: &str) -> bool {
    stdout.is_empty()
        && tool == Tool::Ruff
        && stderr == "warning: No Python files found under the given path(s)\n"
}

/// Whether a path is a source a Python checker walking its folders reads.
pub(crate) fn source(path: &Path) -> bool {
    path.extension().is_some_and(|x| x == "py" || x == "pyi")
}

/// Where a Python launcher keeps the tools it installed, beneath a project folder.
pub(crate) fn installed_dir(launcher: &str) -> Option<&'static str> {
    (launcher == "uv").then_some(".venv/bin")
}

/// Ruff names each file it checked on stderr; that list must be the files it was given.
pub(crate) fn verify_reported(
    unit: &Unit,
    ctx: &Ctx<'_>,
    files: &[String],
    reported: &[String],
) -> invoke::Result<()> {
    if unit.tool != Tool::Ruff {
        return Ok(());
    }
    let cwd = unit.cwd(ctx.root);
    let place = Place {
        root: ctx.root,
        cwd: &cwd,
    };
    let checked = inputs::listed(unit.tool, &reported.join("\n"), place)
        .map_err(|_| invoke::unreadable(unit, "could not verify the reported checks"))?;
    if checked != files {
        return Err(invoke::unreadable(
            unit,
            "did not report checks on every discovered input",
        ));
    }
    Ok(())
}
