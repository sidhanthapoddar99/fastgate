//! Invoke pinned tools and report structured failures without echoing their output.

use super::Ctx;
use crate::finding::Place;
use crate::parse::{self, Output, Report, Warnings};
use crate::process::{self, Failed};
use crate::result::InvocationExit;
use crate::tool::{Argv, Exit, meaning, version_in};
use crate::unit::Unit;
use fast_gate_diag::{Diagnostic, codes::lint as code};

pub type Result<T> = std::result::Result<T, Box<Diagnostic>>;

/// The tool's version, which must be the one the unit pins.
pub fn version(unit: &Unit, ctx: &Ctx<'_>) -> Result<String> {
    let out = call(unit, ctx, &["--version".into()], &[])?;

    let found = match out.code {
        Some(0) if out.stderr.is_empty() => version_in(unit.tool, &out.stdout),
        Some(0) => Err("unexpected version output on stderr".to_owned()),
        c => Err(format!("it exited {c:?}")),
    };
    let tool = unit.tool.name();
    match found {
        Ok(v) if v == unit.version => Ok(v),
        Ok(_) => Err(error(
            &code::TOOL_VERSION,
            format!("{}: {tool} did not match the configured version", unit.name),
        )),
        Err(why) => Err(error(
            &code::TOOL_VERSION,
            format!(
                "{}: `{tool} --version` gave no version record ({why})",
                unit.name
            ),
        )),
    }
}

/// The tool run over `paths` with `words` before them, and its output, unread.
pub fn call(
    unit: &Unit,
    ctx: &Ctx<'_>,
    words: &[String],
    env: &[(String, String)],
) -> Result<Output> {
    call_with(unit, ctx, words, env, None)
}

fn call_with(
    unit: &Unit,
    ctx: &Ctx<'_>,
    words: &[String],
    env: &[(String, String)],
    checker_arg: Option<usize>,
) -> Result<Output> {
    let mut argv = unit.launcher.clone();
    argv.push(
        unit.executable
            .as_deref()
            .unwrap_or(unit.tool.name())
            .into(),
    );
    argv.extend(words.iter().cloned());
    let mut environment = env.to_vec();
    if unit.tool == crate::Tool::Mypy {
        environment.push(("PYTHONDONTWRITEBYTECODE".into(), "1".into()));
    }
    if unit.tool == crate::Tool::Tsc && ctx.control.inherit_affinity {
        environment.push(("GOMAXPROCS".into(), ctx.threads.max(1).to_string()));
    }
    process::run(
        &argv,
        &environment,
        &unit.cwd(ctx.root),
        ctx.threads,
        ctx.limit,
        ctx.control,
        checker_arg.map(|arg| arg + unit.launcher.len() + 1),
    )
    .map_err(|f| failed(unit, f))
}

pub(super) struct Checked {
    pub report: Report,
    pub exit: InvocationExit,
}

/// The tool run over `paths` in the context's mode, its report read whole.
pub(super) fn check(unit: &Unit, ctx: &Ctx<'_>, argv: &Argv, paths: &[String]) -> Result<Checked> {
    check_with_policy(unit, ctx, argv, paths, |_| {
        Ok(Warnings::of(unit.tool, &unit.args))
    })
}

/// Only the actual TypeScript check can ask for the compiler loan.
pub(super) fn compiler(unit: &Unit, ctx: &Ctx<'_>, argv: &Argv) -> Result<Checked> {
    if ctx.control.compiler_cpu.is_none() {
        return check(unit, ctx, argv, &[]);
    }
    let words = argv.words(&unit.args, &[]);
    let checker_arg = words
        .iter()
        .rposition(|word| word == "--checkers")
        .map(|option| option + 1)
        .ok_or_else(|| unreadable(unit, "has no compiler width argument"))?;
    let out = call_with(unit, ctx, &words, &argv.env, Some(checker_arg))?;
    decode(unit, ctx, &out, Warnings::of(unit.tool, &unit.args))
}

pub(super) fn check_with_policy(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    paths: &[String],
    policy: impl FnOnce(&Report) -> Result<Warnings>,
) -> Result<Checked> {
    let out = call(unit, ctx, &argv.words(&unit.args, paths), &argv.env)?;
    decode_with_policy(unit, ctx, &out, policy)
}

pub(super) fn decode(
    unit: &Unit,
    ctx: &Ctx<'_>,
    out: &Output,
    warnings: Warnings,
) -> Result<Checked> {
    decode_with_policy(unit, ctx, out, |_| Ok(warnings))
}

fn decode_with_policy(
    unit: &Unit,
    ctx: &Ctx<'_>,
    out: &Output,
    policy: impl FnOnce(&Report) -> Result<Warnings>,
) -> Result<Checked> {
    let cwd = unit.cwd(ctx.root);
    let place = Place {
        root: ctx.root,
        cwd: &cwd,
    };
    let native = parse::read_native(unit.tool, ctx.mode, out, place)
        .map_err(|why| unreadable(unit, &why))?;
    let warnings = policy(&native.report)?;
    let report = native
        .finish(warnings)
        .map_err(|why| unreadable(unit, &why))?;
    if let Some(budget) = ctx.control.report_budget {
        budget.charge(unit, report.findings.len())?;
    }
    let exit = match out.code.map(|code| meaning(unit.tool, ctx.mode, code)) {
        Some(Exit::Clean) => InvocationExit::Clean,
        Some(Exit::Findings) => InvocationExit::Findings,
        _ => return Err(unreadable(unit, "has no recognized check exit")),
    };
    Ok(Checked { report, exit })
}

/// An unexplained report is unusable. Its bytes can include project secrets.
pub fn unreadable(unit: &Unit, why: &str) -> Box<Diagnostic> {
    error(
        &code::TOOL_OUTPUT,
        format!("{}: {} {why}", unit.name, unit.tool.name()),
    )
}

pub fn error(c: &'static fast_gate_diag::Code, cause: String) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(c, cause))
}

fn failed(unit: &Unit, f: Failed) -> Box<Diagnostic> {
    let tool = unit.tool.name();
    match f {
        Failed::Refused(mut d) => {
            d.cause = format!("{}: {}", unit.name, d.cause);
            d
        }
        Failed::Start(why) => error(&code::TOOL_MISSING, format!("{}: {why}", unit.name)),
        Failed::Timeout(limit) => error(
            &code::TOOL_TIMEOUT,
            format!(
                "{}: {tool} ran past {}s and was stopped",
                unit.name,
                limit.as_secs()
            ),
        ),
        Failed::Incomplete(why) => error(
            &code::TOOL_OUTPUT,
            format!("{}: {tool}'s output was not all read: {why}", unit.name),
        ),
    }
}
