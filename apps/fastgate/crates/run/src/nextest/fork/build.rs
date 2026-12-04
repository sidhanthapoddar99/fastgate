//! Cargo owns the test artifacts. Run both Cargo queries in the scheduler's scope.

use super::wire;
use crate::contract::RunCtx;
use fastgate_config::Nextest;
use fastgate_process::process::capture::{
    ByteBudget, CaseGroups, MAX_OUTPUT, RawOutput, RecorderGroup, capture_case,
};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

#[derive(Deserialize, Serialize)]
pub(super) struct Cargo {
    metadata: Vec<String>,
    binaries: Vec<String>,
}

impl Cargo {
    pub(super) fn profile_directory(&self) -> &str {
        match cargo_profile(&self.binaries) {
            "dev" | "test" => "debug",
            "release" | "bench" => "release",
            custom => custom,
        }
    }

    pub fn new(ctx: &RunCtx<'_>, settings: &Nextest) -> Self {
        let mut binaries = [
            "cargo",
            "test",
            "--no-run",
            "--message-format=json-render-diagnostics",
        ]
        .map(String::from)
        .to_vec();
        binaries.extend(crate::cargo_args(&settings.build, "--profile"));
        binaries.extend(crate::cargo_target_args(&settings.build.targets));
        Self {
            metadata: metadata_args(ctx, settings),
            binaries: ctx.cargo_command(binaries),
        }
    }

    pub fn metadata(&self, deadline: Instant) -> Result<Vec<u8>, String> {
        metadata_output(capture(&self.metadata, "metadata", deadline, None, None)?)
    }

    pub fn binaries(&self, deadline: Instant) -> Result<Vec<u8>, wire::Reply> {
        binaries_output(capture(&self.binaries, "test", deadline, None, None))
    }

    pub(super) fn retired_metadata(
        &self,
        groups: &CaseGroups,
        deadline: Instant,
    ) -> Result<(Vec<u8>, bool), String> {
        let output = capture(&self.metadata, "metadata", deadline, None, Some(groups))?;
        let retired = !output.survivors && !output.leaked;
        Ok((metadata_output(output)?, retired))
    }

    pub(super) fn retired_binaries(
        &self,
        groups: &CaseGroups,
        deadline: Instant,
    ) -> Result<(Vec<u8>, bool), wire::Reply> {
        let output = capture(&self.binaries, "test", deadline, None, Some(groups));
        let retired = output
            .as_ref()
            .is_ok_and(|output| !output.survivors && !output.leaked);
        Ok((binaries_output(output)?, retired))
    }

    pub(super) fn producer_metadata(
        &self,
        program: &Path,
        target: &Path,
        build: &Path,
        deadline: Instant,
    ) -> Result<Vec<u8>, String> {
        let metadata = producer_run(&self.metadata, "metadata", program, target, build, deadline)?;
        producer_metadata_placement(&metadata, target, build)
    }

    pub(super) fn producer_workspace(
        &self,
        program: &Path,
        cwd: &Path,
        deadline: Instant,
        group: &RecorderGroup,
    ) -> Result<PathBuf, String> {
        let manifest = self
            .metadata
            .windows(2)
            .find_map(|args| (args[0] == "--manifest-path").then_some(&args[1]))
            .ok_or("the Rust producer has no manifest path")?;
        // Resolve the workspace without doing dependency discovery. The recorded metadata
        // must name the same directory before the producer can carry evidence.
        let mut command = group.command(program).map_err(|why| why.to_string())?;
        command.current_dir(cwd).args([
            "locate-project",
            "--workspace",
            "--message-format",
            "plain",
            "--offline",
            "--manifest-path",
            manifest,
        ]);
        let output = capture_case(
            command,
            deadline,
            Duration::from_secs(2),
            ByteBudget::new(4096),
        )
        .map_err(|why| format!("could not locate Cargo's workspace: {why:?}"))?;
        if !output.status.success() || output.survivors || output.leaked {
            return Err("Cargo did not locate its workspace manifest".into());
        }
        let manifest = String::from_utf8(output.stdout).map_err(|why| why.to_string())?;
        let manifest = Path::new(manifest.trim_end_matches('\n'));
        manifest
            .parent()
            .filter(|path| path.is_absolute())
            .and_then(|path| path.canonicalize().ok())
            .ok_or_else(|| "Cargo returned an unresolved workspace path".into())
    }

    pub(super) fn producer_binaries(
        &self,
        program: &Path,
        target: &Path,
        build: &Path,
        deadline: Instant,
    ) -> Result<Vec<u8>, String> {
        // Cargo applies this legacy variable after profile and build config. Preserve the
        // caller's environment and leave the optional producer unavailable if it can win.
        if std::env::var_os("CARGO_INCREMENTAL").is_some_and(|value| value != "0") {
            return Err(
                "the inherited CARGO_INCREMENTAL prevents a non-incremental producer".into(),
            );
        }
        producer_run(&self.binaries, "test", program, target, build, deadline)
    }
}

fn cargo_profile(argv: &[String]) -> &str {
    argv.windows(2)
        .find_map(|pair| (pair[0] == "--profile").then_some(pair[1].as_str()))
        .unwrap_or("test")
}

fn producer_run(
    argv: &[String],
    verb: &str,
    program: &Path,
    target: &Path,
    build: &Path,
    deadline: Instant,
) -> Result<Vec<u8>, String> {
    let argv = producer_args(argv, target, build)?;
    let output = capture(&argv, verb, deadline, Some(program), None)?;
    if output.survivors || !output.status.success() {
        return Err(format!(
            "Cargo {verb} did not complete the recorded producer"
        ));
    }
    Ok(output.stdout)
}

fn producer_args(argv: &[String], target: &Path, build: &Path) -> Result<Vec<String>, String> {
    let mut args = Vec::with_capacity(argv.len() + 5);
    let mut cli = argv.iter();
    while let Some(arg) = cli.next() {
        if arg == "--target-dir" {
            let _ = cli.next();
        } else if arg == "--config" {
            let setting = cli.next().ok_or("missing Cargo config")?;
            if !setting.starts_with("build.target-dir=") && !setting.starts_with("build.build-dir=")
            {
                args.extend([arg.clone(), setting.clone()]);
            }
        } else {
            args.push(arg.clone());
        }
    }
    let target = target
        .to_str()
        .ok_or("the private Cargo target directory is not UTF-8")?;
    let build = build
        .to_str()
        .ok_or("the private Cargo build directory is not UTF-8")?;
    if argv.get(1).is_some_and(|verb| verb == "test") {
        // Cargo's legacy CARGO_TARGET_DIR takes precedence over build.target-dir. The
        // test subcommand's explicit flag still wins without hiding it from rustc.
        args.extend(["--target-dir".into(), target.to_owned()]);
        let profile = toml::Value::String(cargo_profile(argv).into());
        args.extend([
            "--config".into(),
            format!("profile.{profile}.incremental=false"),
            // Also disable incremental compiling for any package-level overrides.
            "--config".into(),
            "build.incremental=false".into(),
        ]);
    } else {
        let target = toml::Value::String(target.to_owned());
        args.extend(["--config".into(), format!("build.target-dir={target}")]);
    }
    let build = toml::Value::String(build.to_owned());
    args.extend(["--config".into(), format!("build.build-dir={build}")]);
    args.push("--offline".into());
    Ok(args)
}

fn producer_metadata_placement(
    metadata: &[u8],
    target: &Path,
    build: &Path,
) -> Result<Vec<u8>, String> {
    let mut reported: serde_json::Value =
        serde_json::from_slice(metadata).map_err(|why| why.to_string())?;
    if reported["build_directory"].as_str().map(Path::new) != Some(build) {
        return Err("recorded Cargo metadata did not resolve the private build directory".into());
    }
    let location = reported
        .get_mut("target_directory")
        .filter(|path| {
            path.as_str()
                .is_some_and(|path| Path::new(path).is_absolute())
        })
        .ok_or("recorded Cargo metadata did not return a target directory")?;
    // Cargo metadata cannot take --target-dir. The recorded no-run can and does, so use
    // that invocation's placement when interpreting its artifact and library paths.
    *location = serde_json::to_value(target).map_err(|why| why.to_string())?;
    serde_json::to_vec(&reported).map_err(|why| why.to_string())
}

pub(in crate::nextest) fn metadata_args(ctx: &RunCtx<'_>, settings: &Nextest) -> Vec<String> {
    let mut argv = vec![
        "cargo".to_owned(),
        "metadata".into(),
        "--format-version=1".into(),
        "--locked".into(),
        "--manifest-path".into(),
        settings.build.manifest.clone(),
    ];
    if !settings.build.features.is_empty() {
        argv.extend(["--features".into(), settings.build.features.join(",")]);
    }
    if let Some(dir) = &settings.build.target_dir {
        argv.extend(["--target-dir".into(), dir.clone()]);
    }
    let mut argv = ctx.cargo_command(argv);
    if let Some(index) = argv.iter().position(|arg| arg == "--target-dir") {
        let value = toml::Value::String(argv[index + 1].clone());
        argv[index..=index + 1]
            .clone_from_slice(&["--config".to_owned(), format!("build.target-dir={value}")]);
    }
    argv
}

fn metadata_output(output: RawOutput) -> Result<Vec<u8>, String> {
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(format!("Cargo metadata returned {}", output.status))
    }
}

fn binaries_output(output: Result<RawOutput, String>) -> Result<Vec<u8>, wire::Reply> {
    use wire::Reply::{Incomplete, Unbuilt};
    let output = output.map_err(|reason| Incomplete { reason })?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    for line in output.stdout.split(|byte| *byte == b'\n') {
        if let Ok(message) = serde_json::from_slice::<serde_json::Value>(line)
            && let Some(rendered) = message["message"]["rendered"].as_str()
        {
            eprint!("{rendered}");
        }
    }
    if output.status.code() == Some(super::super::BUILD_FAILED) {
        Err(Unbuilt {
            reason: "Cargo failed to build the native tests".into(),
        })
    } else {
        Err(Incomplete {
            reason: format!("Cargo build returned {}", output.status),
        })
    }
}

fn capture(
    argv: &[String],
    verb: &str,
    deadline: Instant,
    producer: Option<&Path>,
    groups: Option<&CaseGroups>,
) -> Result<RawOutput, String> {
    let [cargo, action, rest @ ..] = argv else {
        return Err("the native runner received no Cargo command".into());
    };
    if cargo != "cargo" || action != verb {
        return Err(format!("the native runner expected Cargo {verb}"));
    }
    let mut command = Command::new(producer.unwrap_or_else(|| Path::new(cargo)));
    command
        .arg(action)
        .args(rest)
        .env_remove("RUSTDOC")
        .env_remove("RUSTC_BOOTSTRAP");
    let grace = Duration::from_secs(2);
    let bytes = ByteBudget::new(MAX_OUTPUT);
    let output = match groups {
        Some(groups) => groups.capture(command, deadline, grace, bytes),
        None => capture_case(command, deadline, grace, bytes),
    }
    .map_err(|why| format!("could not verify Cargo {verb}: {why:?}"))?;
    std::io::stderr()
        .write_all(&output.stderr)
        .map_err(|why| why.to_string())?;
    if output.leaked {
        return Err(format!("Cargo {verb} did not close its output"));
    }
    Ok(output)
}

#[cfg(test)]
mod tests;
