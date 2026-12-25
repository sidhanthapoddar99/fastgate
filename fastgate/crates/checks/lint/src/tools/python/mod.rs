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
use crate::tools::{PassReads, ThreadLimit};
use fastgate_diag::findings::finding::Place;
use fastgate_workspace::check::{Tool, Unit};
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

/// Asks Ruff to report a file that it could not read as a finding, also where the project picks other
/// rules. Without it such a file is a warning beside a clean exit, and nothing else tells it from a file
/// without a finding.
const RUFF_UNREAD: &str = "--extend-select=E902";

/// The words before and after the project's arguments.
pub(crate) fn command(tool: Tool) -> Option<(&'static [&'static str], &'static [&'static str])> {
    Some(match tool {
        Tool::Ruff => (
            &["check", "--output-format", "json", "--verbose"],
            &[
                "--no-fix",
                "--no-fix-only",
                "--no-cache",
                "--force-exclude",
                RUFF_UNREAD,
            ],
        ),
        Tool::Ty => (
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
        Tool::Mypy => (
            &["-O", "json", "-v"],
            &["--no-incremental", MYPY_NULL_CACHE, "--junit-xml="],
        ),
        _ => return None,
    })
}

/// The files mypy and ty open: sources, the marker of a typed package, the module list of a
/// typeshed, an environment's own config, and the files that say what Git ignores. Ruff checks one
/// file at a time and is quick, so an edit of any file may run it again.
pub(crate) fn pass_reads(tool: Tool) -> Option<PassReads> {
    if tool == Tool::Ruff {
        return Some(PassReads {
            every: true,
            checks: &["py", "pyi", "pyw", "ipynb"],
            git_ignores: true,
            ..PassReads::default()
        });
    }
    matches!(tool, Tool::Mypy | Tool::Ty).then_some(PassReads {
        endings: &["py", "pyi", "pyw", "ipynb", "pth"],
        names: &[
            "py.typed",
            "VERSIONS",
            "pyvenv.cfg",
            ".gitignore",
            ".ignore",
        ],
        python: true,
        git_ignores: tool == Tool::Ty,
        ..PassReads::default()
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
pub(crate) fn exit(tool: Tool, code: i32) -> Option<Exit> {
    Some(match (tool, code) {
        (Tool::Ruff | Tool::Ty, 1) => Exit::Findings,
        (Tool::Mypy, 1 | 2) => Exit::Findings,
        (Tool::Ruff | Tool::Mypy | Tool::Ty, _) => Exit::Other,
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

/// The variables the tool's process gets besides the thread limit.
pub(crate) fn environment(command: &mut Command, tool: Tool) {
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

/// Whether a path is a source a Python checker walking its folders reads.
pub(crate) fn source(path: &Path) -> bool {
    path.extension().is_some_and(|x| x == "py" || x == "pyi")
}

/// Where a Python launcher keeps the tools it installed, beneath a project folder.
pub(crate) fn installed_dir(launcher: &str) -> Option<&'static str> {
    (launcher == "uv").then_some(".venv/bin")
}

/// The switch that keeps a Python launcher's own remarks out of the tool's output. uv warns about a
/// project without `requires-python`, or about a `VIRTUAL_ENV` that is not the project's, and still
/// starts the tool. Its errors stay.
pub(crate) fn quiet_switch(launcher: &str) -> Option<&'static str> {
    (launcher == "uv").then_some("--quiet")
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
