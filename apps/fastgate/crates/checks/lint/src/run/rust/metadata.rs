//! Cargo is the authority for which packages and target editions its manifest declares.

use super::super::{Ctx, invoke};
use fastgate_workspace::check::Unit;
use serde::Deserialize;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
pub(super) struct Workspace {
    pub(super) workspace_root: PathBuf,
    pub(super) workspace_members: BTreeSet<String>,
    pub(super) packages: Vec<Package>,
}

#[derive(Deserialize)]
pub(super) struct Package {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) manifest_path: PathBuf,
    pub(super) edition: String,
    pub(super) targets: Vec<Target>,
}

#[derive(Deserialize)]
pub(super) struct Target {
    pub(super) src_path: PathBuf,
    pub(super) edition: String,
}

pub(super) fn read(unit: &Unit, ctx: &Ctx<'_>, manifest: &Path) -> invoke::Result<Workspace> {
    let manifest_name = manifest
        .to_str()
        .ok_or_else(|| invoke::unreadable(unit, "needs a UTF-8 Cargo manifest path"))?;
    let words = [
        "metadata",
        "--locked",
        "--offline",
        "--no-deps",
        "--format-version=1",
        "--manifest-path",
        manifest_name,
    ]
    .map(str::to_owned);
    let out = invoke::cargo_metadata(unit, ctx, &words)?;
    if out.code != Some(0) {
        return Err(invoke::unreadable(
            unit,
            "could not read its locked Cargo workspace",
        ));
    }
    let workspace: Workspace = serde_json::from_str(&out.stdout)
        .map_err(|_| invoke::unreadable(unit, "returned invalid Cargo metadata"))?;
    if !workspace.workspace_root.starts_with(ctx.root) {
        return Err(invoke::unreadable(
            unit,
            "the Cargo workspace is outside the project",
        ));
    }
    Ok(workspace)
}
