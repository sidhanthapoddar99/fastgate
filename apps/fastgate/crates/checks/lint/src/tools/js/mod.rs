//! tsc, oxlint and oxfmt: their command lines, exit codes, version records, config files, the
//! installed package tree a Node or Bun launcher reads, report readers, oxlint's warning policy
//! and TypeScript's whole-program check.

pub mod configs;
pub(crate) mod inventory;
pub(crate) mod packages;
pub(crate) mod parse;
pub(crate) mod tsc;

use crate::parse::{Warnings, json_error};
use crate::run::{Ctx, invoke};
use crate::tool::{Argv, Exit};
use crate::tools::ThreadLimit;
use fastgate_workspace::check::{Mode, Tool, Unit};
use std::process::Command;

/// The names that decide how these tools resolve their inputs.
pub(crate) const RESOLUTION_NAMES: &[&str] = &["package.json", "node_modules"];

/// The words before and after the project's arguments.
pub(crate) fn command(
    tool: Tool,
    mode: Mode,
) -> Option<(&'static [&'static str], &'static [&'static str])> {
    Some(match (tool, mode) {
        (Tool::Oxlint, Mode::Check) => (&["-f", "json"], &[]),
        (Tool::Oxlint, Mode::Fix) => (&["-f", "json"], &["--fix"]),
        (Tool::Oxlint, Mode::FixUnsafe) => (&["-f", "json"], &["--fix", "--fix-suggestions"]),
        (Tool::Oxfmt, Mode::Check) => (&[], &["--check"]),
        (Tool::Oxfmt, _) => (&[], &["--write"]),
        (Tool::Tsc, _) => (
            &["--pretty", "false"],
            &[
                "--noEmit",
                "--incremental",
                "false",
                "--noCheck",
                "false",
                "--listFiles",
            ],
        ),
        _ => return None,
    })
}

/// The thread limit `n` as words and variables.
pub(crate) fn thread_limit(tool: Tool, n: &str) -> Option<ThreadLimit> {
    match tool {
        Tool::Oxlint | Tool::Oxfmt => {
            Some((vec!["--threads".to_owned(), n.to_owned()], Vec::new()))
        }
        Tool::Tsc => Some((vec!["--checkers".to_owned(), n.to_owned()], Vec::new())),
        _ => None,
    }
}

/// What a nonzero exit code means.
///
/// - oxlint: 1 errors, or warnings past `--max-warnings` or `--deny-warnings`.
/// - oxfmt: 1 a file would change, 2 a file it cannot parse, reported; its other exit 2, every
///   file excluded, the report reader tells apart.
/// - tsc: 1 errors and no output, 2 errors and output written.
pub(crate) fn exit(tool: Tool, mode: Mode, code: i32) -> Option<Exit> {
    Some(match (tool, mode, code) {
        (Tool::Oxlint, Mode::Check, 1) => Exit::Findings,
        (Tool::Tsc, Mode::Check, 1 | 2) => Exit::Findings,
        (Tool::Oxfmt, Mode::Check, 1 | 2) => Exit::Findings,
        // Fixing reports what is left, and exits 1 when something is.
        (Tool::Oxlint, Mode::Fix | Mode::FixUnsafe, 1) => Exit::Findings,
        (Tool::Oxfmt, Mode::Fix | Mode::FixUnsafe, 2) => Exit::Findings,
        (Tool::Oxlint | Tool::Oxfmt | Tool::Tsc, _, _) => Exit::Other,
        _ => return None,
    })
}

/// The version in the tool's one line: `Version: 1.95.0` (oxlint and oxfmt) or `Version 7.0.2`
/// (tsc).
pub(crate) fn version(tool: Tool, line: &str) -> Option<&str> {
    match tool {
        Tool::Oxlint | Tool::Oxfmt => line.strip_prefix("Version: "),
        Tool::Tsc => line.strip_prefix("Version "),
        _ => None,
    }
}

/// oxlint's `--deny-warnings` and `--max-warnings=N` make warnings past the limit fail the run.
pub(crate) fn warning_limit(tool: Tool, args: &[String]) -> Option<usize> {
    if tool != Tool::Oxlint {
        return None;
    }
    let mut limit = None;
    let mut deny = false;
    let mut words = args.iter();
    while let Some(a) = words.next() {
        if a == "--deny-warnings" {
            deny = true;
        } else if let Some(n) = a.strip_prefix("--max-warnings=") {
            limit = n.parse().ok();
        } else if a == "--max-warnings" {
            limit = words.next().and_then(|n| n.parse().ok());
        }
    }
    if deny { Some(0) } else { limit }
}

/// The effective warning policy oxlint prints for the unit's first file, after config
/// inheritance and the unit's own arguments; the default for any other tool.
pub(crate) fn warning_policy(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    first: &str,
) -> invoke::Result<Warnings> {
    if unit.tool != Tool::Oxlint {
        return Ok(Warnings::default());
    }
    let sample = unit
        .from_root(first)
        .ok_or_else(|| invoke::unreadable(unit, "cannot name a file for the warning policy"))?;
    let args: Vec<_> = ["--print-config".to_owned()]
        .into_iter()
        .chain(unit.args.iter().cloned())
        .chain(argv.threads.iter().cloned())
        .chain([fastgate_workspace::check::paths::word(sample)])
        .collect();
    let out = invoke::call(unit, ctx, &args, &argv.env)?;
    if out.code != Some(0) || !out.stderr.is_empty() {
        return Err(invoke::unreadable(
            unit,
            "could not verify its effective warning policy",
        ));
    }
    printed_policy(&out.stdout)
        .map_err(|_| invoke::unreadable(unit, "did not print a valid effective warning policy"))
}

/// Oxlint prints the effective root policy after config inheritance and CLI overrides.
fn printed_policy(stdout: &str) -> Result<Warnings, String> {
    use serde::Deserialize;

    #[derive(Deserialize)]
    struct Config {
        #[serde(rename = "rules")]
        _rules: std::collections::BTreeMap<String, serde::de::IgnoredAny>,
        #[serde(default)]
        options: Options,
    }

    #[derive(Default, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    struct Options {
        deny_warnings: bool,
        max_warnings: Option<usize>,
    }

    let options = serde_json::from_str::<Config>(stdout)
        .map_err(json_error)?
        .options;
    Ok(Warnings {
        limit: if options.deny_warnings {
            Some(0)
        } else {
            options.max_warnings
        },
    })
}

/// Whether the tool writes its findings or progress to stderr.
pub(crate) fn reports_on_stderr(tool: Tool) -> bool {
    tool == Tool::Oxfmt
}

/// Whether the tool explicitly reports an empty input, which needs no finding to agree with.
pub(crate) fn reports_empty_input(tool: Tool) -> bool {
    tool == Tool::Oxfmt
}

/// Whether the tool checks a whole program, so a changed file can change any finding.
pub(crate) fn checks_whole_program(tool: Tool) -> bool {
    tool == Tool::Tsc
}

/// Whether the tool's units share one walk of the checkout for their native candidates.
pub(crate) fn shares_project_walk(tool: Tool) -> bool {
    tool == Tool::Tsc
}

/// The variables the tool's process gets besides the thread limit. tsc's native compiler reads
/// `GOMAXPROCS` for its thread count, which a lane with no CPU placement of its own sets.
pub(crate) fn environment(command: &mut Command, tool: Tool, ctx: &Ctx<'_>) {
    if tool == Tool::Tsc && ctx.control.inherit_affinity {
        command.env("GOMAXPROCS", ctx.threads.max(1).to_string());
    }
}

/// Where a JavaScript launcher keeps the tools it installed, beneath a project folder.
pub(crate) fn installed_dir(launcher: &str) -> Option<&'static str> {
    (launcher == "bun").then_some("node_modules/.bin")
}
