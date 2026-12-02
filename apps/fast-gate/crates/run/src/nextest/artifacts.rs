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
) -> Option<Vec<String>> {
    if !ctx.launcher.captures_artifacts() || !ctx.run.wrap.is_empty() {
        return None;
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
    files.write(&files.list_script, &text).ok()?;
    let ended = ctx.launcher.run(
        &super::sh(&files.list_script),
        &crate::rust_runner_env(),
        ctx.target_cap(),
        &mut |_| true,
    );
    let retired = ctx.launcher.freeze().ok()?;
    if retired != Retire::Clean || !ended.is_ok_and(|end| end.exit == Some(0) && !end.killed) {
        return None;
    }
    let bytes = files.folder.read_bounded(BINARIES, METADATA_LIMIT).ok()??;
    let metadata: BinaryList = serde_json::from_slice(&bytes).ok()?;
    let paths: BTreeSet<_> = metadata
        .binaries
        .0
        .into_values()
        .map(|bin| bin.path)
        .collect();
    if !ctx.launcher.capture_executables(paths) {
        return None;
    }
    Some(vec![
        "--cargo-metadata".into(),
        cargo_path.to_str()?.into(),
        "--binaries-metadata".into(),
        binaries_path.to_str()?.into(),
    ])
}
