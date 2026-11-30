//! Independent package evidence for Cargo's empty library selection.

use crate::{contract::RunCtx, process::Retire};
use fast_gate_config::RustBuild;
use serde::Deserialize;

#[derive(Deserialize)]
struct Workspace {
    packages: Vec<Package>,
    workspace_default_members: Vec<String>,
}

#[derive(Deserialize)]
struct Package {
    id: String,
    name: String,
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
        observe(ctx, &argv, |line| serde_json::from_str(line).ok())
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
    build
        .packages
        .iter()
        .all(|spec| selected_has_no_library(ctx, build, &workspace, spec))
}

fn selected_has_no_library(
    ctx: &RunCtx<'_>,
    build: &RustBuild,
    workspace: &Workspace,
    spec: &str,
) -> bool {
    if spec.contains(['*', '?', '[']) && !spec.contains(['/', ':', '@', '#']) {
        let Ok(glob) = globset::Glob::new(spec) else {
            return false;
        };
        let glob = glob.compile_matcher();
        let mut matches = workspace
            .packages
            .iter()
            .filter(|package| glob.is_match(&package.name));
        return matches.next().is_some_and(Package::has_no_library)
            && matches.all(Package::has_no_library);
    }
    let mut argv = cargo("pkgid", build);
    argv.extend(["--package".into(), spec.into()]);
    observe(ctx, &argv, |line| {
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

fn observe<T>(
    ctx: &RunCtx<'_>,
    argv: &[String],
    mut parse: impl FnMut(&str) -> Option<T>,
) -> Option<T> {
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
    let [value]: [T; 1] = values.try_into().ok()?;
    Some(value)
}
