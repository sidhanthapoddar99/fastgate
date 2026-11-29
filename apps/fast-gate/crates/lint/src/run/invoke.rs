//! One call of a tool, and what fast-gate says when it fails. A message names the unit, the tool
//! and the start of what it printed, never the launcher's arguments or the whole output, because a
//! report can reach a CI log.

use super::Ctx;
use crate::finding::Place;
use crate::parse::{self, Output, Report, Warnings};
use crate::process::{self, Failed};
use crate::tool::{Argv, version_in};
use crate::unit::Unit;
use fast_gate_diag::{Diagnostic, codes::lint as code};

pub type Result<T> = std::result::Result<T, Box<Diagnostic>>;

/// The tool's version, which must be the one the unit pins.
pub fn version(unit: &Unit, ctx: &Ctx<'_>) -> Result<String> {
    let mut argv = unit.launcher.clone();
    argv.push("--version".to_owned());
    let out =
        process::run(&argv, &[], &unit.cwd(ctx.root), ctx.limit).map_err(|f| failed(unit, f))?;
    let printed = format!("{}\n{}", out.stdout, out.stderr);
    let found = match out.code {
        Some(0) => version_in(unit.tool, &printed),
        c => Err(format!("it exited {c:?}")),
    };
    let tool = unit.tool.name();
    match found {
        Ok(v) if v == unit.version => Ok(v),
        Ok(v) => Err(error(
            &code::TOOL_VERSION,
            format!(
                "{}: {tool} is {v}, and the unit pins {}",
                unit.name, unit.version
            ),
        )),
        Err(why) => Err(error(
            &code::TOOL_VERSION,
            format!(
                "{}: `{tool} --version` gave no version record ({why}): {}",
                unit.name,
                parse::excerpt(&printed)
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
    let mut argv = unit.launcher.clone();
    argv.extend(words.iter().cloned());
    process::run(&argv, env, &unit.cwd(ctx.root), ctx.limit).map_err(|f| failed(unit, f))
}

/// The tool run over `paths` in the context's mode, its report read whole.
pub fn check(unit: &Unit, ctx: &Ctx<'_>, argv: &Argv, paths: &[String]) -> Result<Report> {
    let out = call(unit, ctx, &argv.words(&unit.args, paths), &argv.env)?;
    let cwd = unit.cwd(ctx.root);
    let place = Place {
        root: ctx.root,
        cwd: &cwd,
    };
    let warnings = Warnings::of(unit.tool, &unit.args);
    parse::read_with(unit.tool, ctx.mode, &out, place, warnings)
        .map_err(|why| unreadable(unit, &why, &out))
}

/// The tool's output could not be read: the reason and the start of what it printed.
pub fn unreadable(unit: &Unit, why: &str, out: &Output) -> Box<Diagnostic> {
    let printed = parse::excerpt(&format!("{}\n{}", out.stdout, out.stderr));
    Box::new(
        Diagnostic::error(
            &code::TOOL_OUTPUT,
            format!("{}: {} {why}", unit.name, unit.tool.name()),
        )
        .note(format!("it printed: {printed}")),
    )
}

pub fn error(c: &'static fast_gate_diag::Code, cause: String) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(c, cause))
}

fn failed(unit: &Unit, f: Failed) -> Box<Diagnostic> {
    let tool = unit.tool.name();
    match f {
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
