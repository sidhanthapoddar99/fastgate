//! Invoke pinned tools and report structured failures without echoing their output.

use super::{Ctx, RECORDED_CLIPPY_INCREMENTAL};
use crate::finding::Place;
use crate::parse::{self, Output, Report, Warnings};
use crate::process::{self, Failed, Role};
use crate::result::InvocationExit;
use crate::tool::{Argv, Exit, meaning, version_in};
use crate::unit::Unit;
use fastgate_diag::{Diagnostic, codes::lint as code};
use std::path::Path;
use std::process::Command;

mod cargo_scripts;

pub type Result<T> = std::result::Result<T, Box<Diagnostic>>;

/// The tool's version, which must be the one the unit pins. A recording keeps the probe as its
/// own unit, with its own log and the version it printed.
pub fn version(unit: &Unit, ctx: &Ctx<'_>) -> Result<String> {
    let words = version_words(unit);
    let out = call_with(unit, ctx, &words, &[], Call::Probe)?;

    let found = match out.code {
        Some(0) if out.stderr.is_empty() => version_in(unit.tool, &out.stdout),
        Some(0) => Err("unexpected version output on stderr".to_owned()),
        c => Err(format!("it exited {c:?}")),
    };
    if let (Some(recording), Ok(version)) = (ctx.control.recording, &found) {
        recording.version(&unit.name, version);
    }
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
    let mut words = Vec::new();
    if unit.tool == crate::Tool::Clippy {
        words.push("clippy".into());
    }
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
    call_with(unit, ctx, words, env, Call::Check)
}

/// The pinned Cargo check, with the workspace already determined by Cargo metadata.
pub(super) fn cargo_check(
    unit: &Unit,
    ctx: &Ctx<'_>,
    words: &[String],
    env: &[(String, String)],
    workspace: &Path,
    cold_mount: Option<&fastgate_observe::ColdCargoMount>,
) -> Result<Output> {
    let script_temp = cargo_scripts::claim(unit, ctx);
    let cargo = process::CargoLaunch {
        workspace: Some(workspace),
        cold_mount,
        script_temp: script_temp.as_ref(),
    };
    call_with(unit, ctx, words, env, Call::CargoCheck(cargo))
}

/// Metadata uses Cargo from the same pinned toolchain as the check.
pub(super) fn cargo_metadata(unit: &Unit, ctx: &Ctx<'_>, words: &[String]) -> Result<Output> {
    call_with(unit, ctx, words, &[], Call::CargoMetadata)
}

enum Call<'a> {
    Probe,
    Check,
    Compiler(usize),
    CargoCheck(process::CargoLaunch<'a>),
    CargoMetadata,
}

fn call_with(
    unit: &Unit,
    ctx: &Ctx<'_>,
    words: &[String],
    env: &[(String, String)],
    call: Call<'_>,
) -> Result<Output> {
    let recorded_clippy = matches!(call, Call::CargoCheck(_)) && ctx.control.recording.is_some();
    let (role, program, checker_arg, cargo) = match call {
        Call::Probe => (Role::Probe, None, None, None),
        Call::Check => (Role::Check, None, None, None),
        Call::Compiler(arg) => (Role::Check, None, Some(arg), None),
        Call::CargoCheck(cargo) => (Role::Check, None, None, Some(cargo)),
        Call::CargoMetadata => (Role::Check, Some(crate::Tool::Clippy), None, None),
    };
    let rust = unit
        .tool
        .rust()
        .then(|| super::rust::launch(unit, ctx.root))
        .transpose()?;
    let argv = command_line(unit, rust.as_ref(), program, words);
    let cwd = unit.cwd(ctx.root);
    let launch = process::Launch {
        argv: &argv,
        cwd: &cwd,
        cores: ctx.threads,
        limit: ctx.limit,
        checker_arg: checker_arg.map(|arg| arg + unit.launcher.len() + 1),
        cargo: (unit.tool == crate::Tool::Clippy
            && rust.is_some()
            && unit.launcher.is_empty()
            && unit.executable.is_none())
        .then_some(cargo.unwrap_or(process::CargoLaunch {
            workspace: None,
            cold_mount: None,
            script_temp: None,
        })),
        target: process::Target {
            unit: &unit.name,
            root: ctx.root,
            role,
        },
    };
    let apply = environment(unit, ctx, env, rust.as_ref(), recorded_clippy);
    let temp = launch.cargo.and_then(|cargo| cargo.script_temp);
    process::run(
        launch,
        |command| {
            apply(command);
            if let Some(temp) = temp {
                cargo_scripts::environment(command, temp.path());
            }
        },
        ctx.control,
    )
    .map_err(|f| failed(unit, f))
}

/// The unit's launcher, its program, from the pinned Rust toolchain when it has one, and `words`.
pub(super) fn command_line(
    unit: &Unit,
    rust: Option<&super::rust::Launch>,
    program: Option<crate::Tool>,
    words: &[String],
) -> Vec<String> {
    let mut argv = unit.launcher.clone();
    let pinned = rust.map(|rust| rust.program(program.unwrap_or(unit.tool)));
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
    rust: Option<&'a super::rust::Launch>,
    recorded_clippy: bool,
) -> impl FnOnce(&mut Command) + 'a {
    move |command| {
        configure_environment(command, unit.tool, ctx, env);
        if recorded_clippy {
            let (key, value) = RECORDED_CLIPPY_INCREMENTAL;
            command.env(key, value);
        }
        if let Some(rust) = rust {
            rust.apply(command);
        }
    }
}

fn configure_environment(
    command: &mut Command,
    tool: crate::Tool,
    ctx: &Ctx<'_>,
    env: &[(String, String)],
) {
    command.envs(env.iter().map(|(key, value)| (key, value)));
    match tool {
        crate::Tool::Mypy => {
            command.env("PYTHONDONTWRITEBYTECODE", "1");
        }
        crate::Tool::Tsc if ctx.control.inherit_affinity => {
            command.env("GOMAXPROCS", ctx.threads.max(1).to_string());
        }
        crate::Tool::Ty => {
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

/// The selected TypeScript payload may borrow CPU until its own tree retires.
pub(super) fn with_compiler_loan(
    unit: &Unit,
    ctx: &Ctx<'_>,
    words: &[String],
    env: &[(String, String)],
) -> Result<Output> {
    if ctx.control.compiler_cpu.is_none() {
        return call(unit, ctx, words, env);
    }
    let checker_arg = words
        .iter()
        .rposition(|word| word == "--checkers")
        .map(|option| option + 1)
        .ok_or_else(|| unreadable(unit, "has no compiler width argument"))?;
    call_with(unit, ctx, words, env, Call::Compiler(checker_arg))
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

pub(super) fn check_words(unit: &Unit, ctx: &Ctx<'_>, words: &[String]) -> Result<Checked> {
    let out = call(unit, ctx, words, &[])?;
    decode(unit, ctx, &out, Warnings::default())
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

pub fn error(c: &'static fastgate_diag::Code, cause: String) -> Box<Diagnostic> {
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
