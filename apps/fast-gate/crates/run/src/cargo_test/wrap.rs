//! Keep Cargo in charge of running tests while enabling JSON only inside the harnesses.

use super::{
    DocPolicy,
    trace::{Program, Programs},
};
use crate::contract::RunCtx;
use crate::folder::Folder;
use fast_gate_diag::{Diagnostic, codes::run as code};
use serde_json::json;
use std::ffi::OsString;
use std::io::{self, Write};
use std::os::unix::process::CommandExt;
use std::process::{Command, ExitCode};

const INTERNAL: &str = "__fastgate-libtest";
const PICK: &str = "FASTGATE_LIBTEST_PICK";
const RUSTDOC: &str = "FASTGATE_LIBTEST_RUSTDOC";
const AUTO_DOC: &str = "FASTGATE_LIBTEST_AUTO_DOC";
const DOCTEST: &str = "FASTGATE_LIBTEST_IN_RUSTDOC";

/// Both wrappers re-enter fast-gate so paths and identifiers can be JSON-escaped before exec.
pub fn dispatch() -> Option<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    if args.next()?.as_os_str() != INTERNAL {
        return None;
    }
    let result = match args
        .next()
        .and_then(|role| role.into_string().ok())
        .as_deref()
    {
        Some("binary") => binary(args.collect()).map(|()| ExitCode::SUCCESS),
        Some("rustdoc") => rustdoc(args.collect()),
        Some("cargo") => cargo(args.collect()).map(|()| ExitCode::SUCCESS),
        _ => Err(io::Error::other("missing libtest wrapper role")),
    };
    Some(match result {
        Ok(exit) => exit,
        Err(err) => {
            eprintln!("fast-gate libtest wrapper: {err}");
            ExitCode::from(125)
        }
    })
}

fn cargo(args: Vec<OsString>) -> io::Result<()> {
    let Some((program, args)) = args.split_first() else {
        return Err(io::Error::other("the libtest wrapper has no Cargo command"));
    };
    let rustdoc = super::rustdoc_tool::resolve(program)?;
    Err(Command::new(program)
        .args(args)
        .env(RUSTDOC, rustdoc)
        .env_remove("RUSTDOC")
        .exec())
}

fn binary(mut args: Vec<OsString>) -> io::Result<()> {
    if args.is_empty() {
        return Err(io::Error::other("Cargo passed no test binary"));
    }
    let path = args.remove(0);
    // Cargo also gives its runner to rustdoc's inner test executables. Their results belong
    // to the surrounding rustdoc marker, with the same package and selection.
    if std::env::var_os(DOCTEST).is_some() {
        return Err(Command::new(path).args(args).exec());
    }
    let id = path
        .to_str()
        .ok_or_else(|| io::Error::other("the test binary path is not UTF-8"))?;
    let selected = selected(&Program::Binary(id.to_owned()))?;
    marker(json!({"fast_gate_binary": id, "selected": selected}))?;
    if selected {
        return Err(Command::new(path)
            .args(args)
            .env("RUSTC_BOOTSTRAP", "1")
            .exec());
    }
    Ok(())
}

fn rustdoc(args: Vec<OsString>) -> io::Result<ExitCode> {
    let rustdoc = std::env::var_os(RUSTDOC).unwrap_or_else(|| "rustdoc".into());
    let mut cmd = Command::new(rustdoc);
    cmd.args(&args);
    if args.iter().any(|arg| arg == "--test") {
        let package = std::env::var("CARGO_PKG_NAME")
            .map_err(|_| io::Error::other("Cargo named no package for its doctests"))?;
        if std::env::var_os(AUTO_DOC).is_some() && doctest_disabled()? {
            marker(json!({"fast_gate_doctests_disabled": package, "selected": false}))?;
            return Ok(ExitCode::SUCCESS);
        }
        let selected = selected(&Program::Doc(package.clone()))?;
        marker(json!({"fast_gate_doctests": package, "selected": selected}))?;
        if !selected {
            return Ok(ExitCode::SUCCESS);
        }
        cmd.env("RUSTC_BOOTSTRAP", "1").env(DOCTEST, "1");
        let exit = cmd
            .status()?
            .code()
            .and_then(|exit| u8::try_from(exit).ok())
            .ok_or_else(|| io::Error::other("rustdoc did not exit normally"))?;
        marker(json!({"fast_gate_doctests_end": package}))?;
        return Ok(ExitCode::from(exit));
    }
    Err(cmd.exec())
}

// Explicit `cargo test --doc` can select a library with `doctest = false`. Automatic
// doctests use Cargo's default policy, which respects that manifest setting.
fn doctest_disabled() -> io::Result<bool> {
    let manifest = std::env::var_os("CARGO_MANIFEST_PATH")
        .ok_or_else(|| io::Error::other("Cargo named no manifest for its doctests"))?;
    let text = std::fs::read_to_string(manifest)?;
    let manifest: toml::Value = toml::from_str(&text).map_err(io::Error::other)?;
    Ok(manifest
        .get("lib")
        .and_then(|lib| lib.get("doctest"))
        .and_then(toml::Value::as_bool)
        == Some(false))
}

fn selected(program: &Program) -> io::Result<bool> {
    let value = std::env::var(PICK).map_err(io::Error::other)?;
    let programs: Programs = serde_json::from_str(&value).map_err(io::Error::other)?;
    Ok(programs.accepts(program))
}

fn marker(value: serde_json::Value) -> io::Result<()> {
    writeln!(io::stdout().lock(), "{value}")
}

pub(super) fn command(
    ctx: &RunCtx<'_>,
    folder: &Folder,
    mut cargo: Vec<String>,
    harness: Vec<String>,
    programs: &Programs,
    docs: DocPolicy,
) -> fast_gate_diag::Result<Vec<String>> {
    let error = |why: &str| {
        Box::new(Diagnostic::error(
            &code::CANNOT_START,
            format!("target `{}`: {why}", ctx.target),
        ))
    };
    let exe = std::env::current_exe().map_err(|e| error(&e.to_string()))?;
    let exe = exe
        .to_str()
        .ok_or_else(|| error("fast-gate's path is not UTF-8"))?;
    let rustdoc_name = "rustdoc.sh";
    folder
        .replace_executable(
            rustdoc_name,
            format!("#!/bin/sh\nexec {} {INTERNAL} rustdoc \"$@\"\n", quote(exe)).as_bytes(),
        )
        .map_err(|why| error(&why))?;
    let rustdoc_path = folder.path().join(rustdoc_name);
    let rustdoc_value = toml::Value::String(rustdoc_path.to_string_lossy().into_owned());
    let runner = json!([exe, INTERNAL, "binary"]);
    cargo.extend([
        "--config".into(),
        format!("target.\"cfg(all())\".runner={runner}"),
        "--config".into(),
        format!("build.rustdoc={rustdoc_value}"),
        "--".into(),
    ]);
    cargo.extend(harness);
    let script = run_script(
        exe,
        &cargo,
        &serde_json::to_string(programs).expect("the program selection is serializable"),
        docs,
    );
    folder
        .replace("cargo-test.sh", script.as_bytes())
        .map_err(|why| error(&why))?;
    Ok(vec![
        "sh".into(),
        folder
            .path()
            .join("cargo-test.sh")
            .to_string_lossy()
            .into_owned(),
    ])
}

fn run_script(exe: &str, cargo: &[String], pick: &str, docs: DocPolicy) -> String {
    let cmd = cargo
        .iter()
        .map(|arg| quote(arg))
        .collect::<Vec<_>>()
        .join(" ");
    let pick = quote(pick);
    let exe = quote(exe);
    let automatic = if docs == DocPolicy::Automatic {
        "export FASTGATE_LIBTEST_AUTO_DOC=1\n"
    } else {
        ""
    };
    format!(
        "# fast-gate: enable unstable libtest JSON only in the test wrappers.\n\
         set -eu\nunset RUSTC_BOOTSTRAP {DOCTEST} {AUTO_DOC}\n{automatic}\
         version=$(cargo --version)\nprintf 'fast-gate-cargo-version %s\\n' \"$version\"\n\
         export {PICK}={pick}\n\
         exec {exe} {INTERNAL} cargo {cmd}\n"
    )
}

fn quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', "'\\''"))
}
