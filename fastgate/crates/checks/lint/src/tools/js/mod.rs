//! tsc, `bun check`, oxlint and oxfmt: their command lines, exit codes, version records, config files, the
//! installed package tree a Node or Bun launcher reads, report readers, oxlint's warning policy
//! and TypeScript's whole-program check.

pub(crate) mod bun_state;
pub mod checker;
pub mod configs;
pub(crate) mod inventory;
pub(crate) mod packages;
pub(crate) mod parse;
pub(crate) mod tsc;

use crate::parse::{Warnings, json_error};
use crate::run::{Ctx, invoke};
use crate::tool::{Argv, Exit};
use crate::tools::{PassReads, ThreadLimit};
use fastgate_workspace::check::{Tool, Unit};

/// The names that decide how these tools resolve their inputs.
pub(crate) const RESOLUTION_NAMES: &[&str] = &["package.json", "node_modules"];

/// The words before and after the project's arguments.
pub(crate) fn command(tool: Tool) -> Option<(&'static [&'static str], &'static [&'static str])> {
    Some(match tool {
        Tool::Oxlint => (&["-f", "json"], &[]),
        Tool::Oxfmt => (&[], &["--check"]),
        // A project with `composite` gets a state file in place of `--incremental false`.
        Tool::Tsc => (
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
        // Every call names its own state file, which the run fills in: without it a tsconfig with
        // `incremental` or `composite` makes Bun keep state inside the project. `--all` keeps Bun
        // from grouping identical errors past 50, so each one is read and counted.
        Tool::BunCheck => (
            &["check", "--no-script", "--pretty", "false", "--all"],
            &[
                "--noEmit",
                "--listFiles",
                "--assumeChangesOnlyAffectDirectDependencies",
                "false",
                "--tsBuildInfoFile",
                bun_state::UNSET,
            ],
        ),
        _ => return None,
    })
}

/// The endings of the files that oxlint checks.
const LINTED: &[&str] = &[
    "ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs", "vue", "svelte", "astro",
];

/// The files that count for tsc. `extends` can name a config of any kind, which the config watch finds.
/// A config of oxlint or oxfmt can be code and load plugins, which may read any file. Both are
/// quick, so an edit of any file may run them again.
pub(crate) fn pass_reads(tool: Tool) -> Option<PassReads> {
    if matches!(tool, Tool::Oxlint | Tool::Oxfmt) {
        return Some(PassReads {
            every: true,
            checks: match tool {
                Tool::Oxlint => LINTED,
                _ => &[],
            },
            node: true,
            git_ignores: true,
            ..PassReads::default()
        });
    }
    tool.checks_typescript().then_some(PassReads {
        endings: inventory::COUNTED,
        node: true,
        ..PassReads::default()
    })
}

/// The thread limit `n` as words and variables.
pub(crate) fn thread_limit(tool: Tool, n: &str) -> Option<ThreadLimit> {
    match tool {
        Tool::Oxlint | Tool::Oxfmt | Tool::BunCheck => {
            Some((vec!["--threads".to_owned(), n.to_owned()], Vec::new()))
        }
        // `--checkers` limits only the checkers; the Go runtime reads this variable for the rest.
        Tool::Tsc => Some((
            vec!["--checkers".to_owned(), n.to_owned()],
            vec![("GOMAXPROCS".to_owned(), n.to_owned())],
        )),
        _ => None,
    }
}

/// What a nonzero exit code means.
///
/// - oxlint: 1 errors, or warnings past `--max-warnings` or `--deny-warnings`.
/// - oxfmt: 1 a file would change, 2 a file it cannot parse, reported; its other exit 2, every
///   file excluded, the report reader tells apart.
/// - tsc: 1 errors and no output, 2 errors and output written.
/// - `bun check`: 1 errors, and also a bad flag or option, which its summary tells apart.
pub(crate) fn exit(tool: Tool, code: i32) -> Option<Exit> {
    Some(match (tool, code) {
        (Tool::Oxlint | Tool::BunCheck, 1) | (Tool::Tsc | Tool::Oxfmt, 1 | 2) => Exit::Findings,
        (Tool::Oxlint | Tool::Oxfmt | Tool::Tsc | Tool::BunCheck, _) => Exit::Other,
        _ => return None,
    })
}

/// The version in the tool's one line: `Version: 1.95.0` (oxlint and oxfmt), `Version 7.0.2`
/// (tsc) or `1.5.0` (Bun).
pub(crate) fn version(tool: Tool, line: &str) -> Option<&str> {
    match tool {
        Tool::Oxlint | Tool::Oxfmt => line.strip_prefix("Version: "),
        Tool::Tsc => line.strip_prefix("Version "),
        Tool::BunCheck => Some(line),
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
    if out.code != Some(0) {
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

/// Where a JavaScript launcher keeps the tools it installed, beneath a project folder.
pub(crate) fn installed_dir(launcher: &str) -> Option<&'static str> {
    (launcher == "bun").then_some("node_modules/.bin")
}
