//! Independent package evidence for Cargo's empty library selection.

use crate::{contract::RunCtx, process::Retire};
use fastgate_config::RustBuild;
use serde::Deserialize;
use std::path::PathBuf;

#[derive(Deserialize)]
struct Workspace {
    packages: Vec<Package>,
    workspace_default_members: Vec<String>,
}

#[derive(Deserialize)]
struct Package {
    id: String,
    name: String,
    version: String,
    manifest_path: PathBuf,
    targets: Vec<Target>,
}

#[derive(Deserialize)]
struct Target {
    kind: Vec<String>,
}

impl Package {
    fn has_no_library(&self) -> bool {
        !self.targets.is_empty()
            && self.targets.iter().all(|target| {
                matches!(target.kind.as_slice(), [kind]
                    if matches!(kind.as_str(), "bin" | "test" | "bench" | "example" | "custom-build"))
            })
    }
}

pub(super) fn has_no_library(ctx: &RunCtx<'_>, build: &RustBuild) -> bool {
    let mut argv = cargo("metadata", build);
    argv.extend(["--no-deps".into(), "--format-version=1".into()]);
    let Some(workspace): Option<Workspace> =
        observe_one(ctx, &argv, |line| serde_json::from_str(line).ok())
    else {
        return false;
    };
    if build.packages.is_empty() {
        return !workspace.workspace_default_members.is_empty()
            && workspace
                .workspace_default_members
                .iter()
                .all(|id| package_has_no_library(&workspace, id));
    }
    if build
        .packages
        .iter()
        .any(|spec| spec.contains(['*', '?', '[']))
    {
        return tree_has_no_library(ctx, build, &workspace);
    }
    build
        .packages
        .iter()
        .all(|spec| selected_has_no_library(ctx, build, &workspace, spec))
}

fn tree_has_no_library(ctx: &RunCtx<'_>, build: &RustBuild, workspace: &Workspace) -> bool {
    // Cargo tree resolves the same package selectors as Cargo test. Match each printed
    // root to one exact workspace package before relying on its target inventory.
    let argv = tree_command(build);
    observe(ctx, &argv, |line| {
        (!line.is_empty()).then(|| {
            let mut matches = workspace.packages.iter().filter(|package| {
                tree_matches(
                    line,
                    &package.name,
                    &package.version,
                    &package.manifest_path,
                )
            });
            matches.next().is_some_and(Package::has_no_library) && matches.next().is_none()
        })
    })
    .is_some_and(|roots| !roots.is_empty() && roots.into_iter().all(|no_library| no_library))
}

pub(crate) fn tree_command(build: &RustBuild) -> Vec<String> {
    let mut argv = [
        "cargo",
        "tree",
        "--depth",
        "0",
        "--prefix",
        "none",
        "--no-dedupe",
        "--color",
        "never",
    ]
    .map(str::to_owned)
    .to_vec();
    argv.extend(crate::cargo_selection_args(build));
    argv
}

pub(crate) fn tree_matches(
    line: &str,
    name: &str,
    version: &str,
    manifest: &std::path::Path,
) -> bool {
    manifest
        .parent()
        .is_some_and(|dir| line == format!("{name} v{version} ({})", dir.display()))
}

fn selected_has_no_library(
    ctx: &RunCtx<'_>,
    build: &RustBuild,
    workspace: &Workspace,
    spec: &str,
) -> bool {
    let mut argv = cargo("pkgid", build);
    argv.extend(["--package".into(), spec.into()]);
    observe_one(ctx, &argv, |line| {
        workspace
            .packages
            .iter()
            .any(|package| package.id == line)
            .then(|| line.to_owned())
    })
    .is_some_and(|id| package_has_no_library(workspace, &id))
}

fn package_has_no_library(workspace: &Workspace, id: &str) -> bool {
    let mut matches = workspace.packages.iter().filter(|package| package.id == id);
    matches.next().is_some_and(Package::has_no_library) && matches.next().is_none()
}

fn cargo(subcommand: &str, build: &RustBuild) -> Vec<String> {
    vec![
        "cargo".into(),
        subcommand.into(),
        "--locked".into(),
        "--manifest-path".into(),
        build.manifest.clone(),
    ]
}

fn observe_one<T>(
    ctx: &RunCtx<'_>,
    argv: &[String],
    parse: impl FnMut(&str) -> Option<T>,
) -> Option<T> {
    let [value]: [T; 1] = observe(ctx, argv, parse)?.try_into().ok()?;
    Some(value)
}

fn observe<T>(
    ctx: &RunCtx<'_>,
    argv: &[String],
    mut parse: impl FnMut(&str) -> Option<T>,
) -> Option<Vec<T>> {
    let mut values = Vec::new();
    let ended = ctx.launcher.run(
        argv,
        &crate::rust_runner_env(),
        ctx.target_cap(),
        &mut |line| {
            if let Some(value) = parse(line) {
                values.push(value);
                false
            } else {
                true
            }
        },
    );
    if ctx.launcher.freeze().ok()? != Retire::Clean
        || !ended.is_ok_and(|end| end.exit == Some(0) && !end.killed)
    {
        return None;
    }
    Some(values)
}
