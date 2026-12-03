//! Cargo owns the test artifacts. Run both Cargo queries in the scheduler's scope.

use super::wire;
use crate::contract::RunCtx;
use fastgate_config::Nextest;
use fastgate_process::process::capture::{ByteBudget, MAX_OUTPUT, capture_case};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

#[derive(Deserialize, Serialize)]
pub(super) struct Cargo {
    metadata: Vec<String>,
    binaries: Vec<String>,
}

impl Cargo {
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
        let output = run(&self.metadata, "metadata", deadline)?;
        if output.status.success() {
            Ok(output.stdout)
        } else {
            Err(format!("Cargo metadata returned {}", output.status))
        }
    }

    pub fn binaries(&self, deadline: Instant) -> Result<Vec<u8>, wire::Reply> {
        use wire::Reply::{Incomplete, Unbuilt};
        let output =
            run(&self.binaries, "test", deadline).map_err(|reason| Incomplete { reason })?;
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

    pub(super) fn producer_metadata(
        &self,
        program: &Path,
        target: &Path,
        build: &Path,
        deadline: Instant,
    ) -> Result<Vec<u8>, String> {
        producer_run(&self.metadata, "metadata", program, target, build, deadline)
    }

    pub(super) fn producer_binaries(
        &self,
        program: &Path,
        target: &Path,
        build: &Path,
        deadline: Instant,
    ) -> Result<Vec<u8>, String> {
        producer_run(&self.binaries, "test", program, target, build, deadline)
    }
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
    let output = capture(&argv, verb, deadline, Some(program))?;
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
    for (key, value) in [("target-dir", target), ("build-dir", build)] {
        let path = value
            .to_str()
            .ok_or("the private Cargo directory is not UTF-8")?;
        let quoted = toml::Value::String(path.to_owned());
        args.extend(["--config".into(), format!("build.{key}={quoted}")]);
    }
    args.push("--offline".into());
    Ok(args)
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

fn run(
    argv: &[String],
    verb: &str,
    deadline: Instant,
) -> Result<fastgate_process::process::capture::RawOutput, String> {
    capture(argv, verb, deadline, None)
}

fn capture(
    argv: &[String],
    verb: &str,
    deadline: Instant,
    producer: Option<&Path>,
) -> Result<fastgate_process::process::capture::RawOutput, String> {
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
    if producer.is_some() {
        for key in [
            "CARGO_TARGET_DIR",
            "CARGO_BUILD_TARGET_DIR",
            "CARGO_BUILD_BUILD_DIR",
            "__CARGO_TEMPORARY_BUILD_DIR_NEW_LAYOUT_OPT_OUT",
        ] {
            command.env_remove(key);
        }
    }
    let output = capture_case(
        command,
        deadline,
        Duration::from_secs(2),
        ByteBudget::new(MAX_OUTPUT),
    )
    .map_err(|why| format!("could not verify Cargo {verb}: {why:?}"))?;
    std::io::stderr()
        .write_all(&output.stderr)
        .map_err(|why| why.to_string())?;
    if output.leaked {
        return Err(format!("Cargo {verb} did not close its output"));
    }
    Ok(output)
}
