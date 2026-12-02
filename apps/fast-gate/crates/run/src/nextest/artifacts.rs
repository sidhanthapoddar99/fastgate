//! With results reuse enabled, run external nextest on the same binaries whose bytes we checked.

use super::{args, fork, script};
use crate::contract::RunCtx;
use crate::process::Retire;
use fast_gate_config::Nextest;
use serde::Deserialize;
use std::{collections::BTreeSet, path::PathBuf};

const CARGO: &str = "cache-cargo.json";
const BINARIES: &str = "cache-binaries.json";
const METADATA_LIMIT: usize = 16 << 20;

#[derive(Deserialize)]
struct BinaryList {
    #[serde(rename = "rust-binaries")]
    binaries: super::list::Unique<Binary>,
    #[serde(rename = "rust-build-meta")]
    build: Build,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Build {
    target_directory: PathBuf,
    non_test_binaries: std::collections::BTreeMap<String, Vec<Helper>>,
}

#[derive(Deserialize)]
struct Helper {
    kind: String,
    path: PathBuf,
}

#[derive(Deserialize)]
struct Binary {
    #[serde(rename = "binary-path")]
    path: PathBuf,
}

pub(super) fn prepare(
    ctx: &RunCtx<'_>,
    settings: &Nextest,
    configs: &args::Configs<'_>,
    files: &script::Files<'_>,
) -> fast_gate_diag::Result<Option<Vec<String>>> {
    if !ctx.launcher.captures_artifacts() || !ctx.run.wrap.is_empty() {
        return Ok(None);
    }
    let cargo_path = files.folder.path().join(CARGO);
    let binaries_path = files.folder.path().join(BINARIES);
    let mut list = args::list_command(settings, configs);
    list.extend(["--list-type".into(), "binaries-only".into()]);
    let text = script::metadata_script(
        &fork::build::metadata_args(ctx, settings),
        &cargo_path,
        &ctx.cargo_command(list),
        &binaries_path,
    );
    super::fault::write(files, &files.list_script, &text)?;
    build(ctx, files)?;
    let Some(paths) = paths(files) else {
        ctx.launcher.refuse_artifacts();
        return Ok(None);
    };
    ctx.launcher.capture_executables(paths);
    Ok(match (cargo_path.to_str(), binaries_path.to_str()) {
        (Some(cargo), Some(binaries)) => Some(vec![
            "--cargo-metadata".into(),
            cargo.into(),
            "--binaries-metadata".into(),
            binaries.into(),
        ]),
        _ => {
            ctx.launcher.refuse_artifacts();
            None
        }
    })
}

fn build(ctx: &RunCtx<'_>, files: &script::Files<'_>) -> fast_gate_diag::Result<()> {
    let ended = ctx.launcher.run(
        &super::sh(&files.list_script),
        &crate::rust_runner_env(),
        ctx.target_cap(),
        &mut |_| true,
    );
    let retired = ctx.launcher.freeze()?;
    let ended = ended?;
    if ended.exit == Some(super::BUILD_FAILED) && !ended.killed && retired == Retire::Clean {
        return Err(super::fault::failed(
            ctx,
            "Cargo failed to build",
            ended.exit,
        ));
    }
    if ended.exit != Some(0) || ended.killed || retired != Retire::Clean {
        return Err(super::fault::unlisted(ctx, &ended));
    }
    Ok(())
}

fn paths(files: &script::Files<'_>) -> Option<BTreeSet<PathBuf>> {
    let bytes = files.folder.read_bounded(BINARIES, METADATA_LIMIT).ok()??;
    let metadata: BinaryList = serde_json::from_slice(&bytes).ok()?;
    let mut paths: BTreeSet<_> = metadata
        .binaries
        .0
        .into_values()
        .map(|bin| bin.path)
        .collect();
    for helper in metadata.build.non_test_binaries.into_values().flatten() {
        if helper.kind == "bin-exe" {
            paths.insert(metadata.build.target_directory.join(helper.path));
        }
    }
    Some(paths)
}
