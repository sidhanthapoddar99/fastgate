//! Invoke pinned tools and report structured failures without echoing their output.

use super::Ctx;
use crate::language::Toolchain;
use crate::parse::{self, Report, Warnings};
use crate::process;
use crate::tool::{Argv, Exit, meaning, version_in};
use fastgate_diag::findings::finding::Place;
use fastgate_diag::findings::result::InvocationExit;
use fastgate_diag::{Diagnostic, codes::lint as code};
use fastgate_exec::process::capture::{Failed, Output};
use fastgate_workspace::check::Unit;
use std::process::Command;

pub type Result<T> = std::result::Result<T, Box<Diagnostic>>;

/// The tool's version, which must be the one the unit pins.
pub fn version(unit: &Unit, ctx: &Ctx<'_>) -> Result<String> {
    let words = version_words(unit);
    let out = call(unit, ctx, &words, &[])?;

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

pub(super) fn version_words(unit: &Unit) -> Vec<String> {
    let mut words: Vec<String> = crate::language::of(unit.tool)
        .into_iter()
        .flat_map(|language| language.version_words(unit.tool))
        .map(|word| (*word).to_owned())
        .collect();
    words.push("--version".into());
    words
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

/// Another program of the unit's pinned toolchain, the one `program` runs, called with `words`.
pub fn call_as(
    unit: &Unit,
    ctx: &Ctx<'_>,
    words: &[String],
    program: fastgate_workspace::check::Tool,
) -> Result<Output> {
    call_with(unit, ctx, words, &[], Some(program))
}

fn call_with(
    unit: &Unit,
    ctx: &Ctx<'_>,
    words: &[String],
    env: &[(String, String)],
    program: Option<fastgate_workspace::check::Tool>,
) -> Result<Output> {
    let toolchain = crate::language::toolchain(unit, ctx.root).transpose()?;
    let argv = command_line(unit, toolchain.as_deref(), program, words);
    let cwd = unit.cwd(ctx.root);
    let launch = process::Launch {
        argv: &argv,
        cwd: &cwd,
        cores: ctx.threads,
        limit: ctx.limit,
    };
    process::run(
        launch,
        environment(unit, ctx, env, toolchain.as_deref()),
        ctx.control,
    )
    .map_err(|f| failed(unit, f))
}

/// The unit's launcher, its program, from its pinned toolchain when it has one, and `words`.
pub(super) fn command_line(
    unit: &Unit,
    toolchain: Option<&dyn Toolchain>,
    program: Option<fastgate_workspace::check::Tool>,
    words: &[String],
) -> Vec<String> {
    let mut argv = unit.launcher.clone();
    let pinned = toolchain.map(|toolchain| toolchain.program(program.unwrap_or(unit.tool)));
    argv.push(
        unit.executable
            .as_deref()
            .or_else(|| pinned.as_deref().and_then(std::path::Path::to_str))
            .unwrap_or(unit.tool.executable())
            .into(),
    );
    argv.extend(words.iter().cloned());
    argv
}

pub(super) fn environment<'a>(
    unit: &'a Unit,
    ctx: &'a Ctx<'a>,
    env: &'a [(String, String)],
    toolchain: Option<&'a dyn Toolchain>,
) -> impl FnOnce(&mut Command) + 'a {
    move |command| {
        configure_environment(command, unit.tool, ctx, env);
        if let Some(toolchain) = toolchain {
            toolchain.apply(command);
        }
    }
}

fn configure_environment(
    command: &mut Command,
    tool: fastgate_workspace::check::Tool,
    ctx: &Ctx<'_>,
    env: &[(String, String)],
) {
    command.envs(env.iter().map(|(key, value)| (key, value)));
    crate::tools::environment(command, tool, ctx);
}

/// A check's report and what its exit said.
pub struct Checked {
    pub report: Report,
    pub exit: InvocationExit,
}

/// The tool run over `paths` in the context's mode, its report read whole.
pub(crate) fn check(unit: &Unit, ctx: &Ctx<'_>, argv: &Argv, paths: &[String]) -> Result<Checked> {
    check_with_policy(unit, ctx, argv, paths, |_| {
        Ok(Warnings::of(unit.tool, &unit.args))
    })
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

/// The tool run with exactly `words`, its report read whole.
pub fn check_words(unit: &Unit, ctx: &Ctx<'_>, words: &[String]) -> Result<Checked> {
    let out = call(unit, ctx, words, &[])?;
    decode(unit, ctx, &out, Warnings::default())
}

pub(crate) fn decode(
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

pub fn error(c: &'static fastgate_diag::Code, cause: String) -> Box<Diagnostic> {
    Diagnostic::error(c, cause).boxed()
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
