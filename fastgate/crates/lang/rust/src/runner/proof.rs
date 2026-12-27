//! Ask Cargo for the build scripts in the recipient's own lane. The outer
//! compiler wrapper belongs to this call only. Cargo still sees the same
//! workspace wrapper path on a subsequent ordinary build.

use super::{RunCtx, RustRunner, args, cargo, clock, shared, test_profile};
use crate::metadata::runner::Metadata;
use fastgate_run::placement::Placement;
use std::collections::{BTreeSet, HashMap};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(super) fn run(runner: &RustRunner<'_>, ctx: &RunCtx<'_>) -> Option<[u8; 32]> {
    let build = &runner.settings.build;
    let Some(Placement::Lane(lane)) = ctx.placement else {
        return None;
    };
    if build.group.is_some() || runner.settings.doc_only || !ctx.run.wrap.is_empty() {
        return None;
    }
    let deadline = clock::now().checked_add(ctx.run.timeout.min(Duration::from_secs(5)))?;
    let meta = cargo::metadata(ctx, build, deadline).ok()?;
    if meta.workspace_root != ctx.root {
        return None;
    }
    let compiler = std::sync::OnceLock::new();
    let profile = test_profile::prepare(ctx, build, &meta, &compiler, deadline).ok()?;
    let wrapper = wrapper(ctx, &meta, &lane.dir.join("ids").join(&lane.id).join("env"))?;
    let placed = command(ctx, build, &wrapper, profile.config_arg.as_deref());
    let env = shared::incremental_env_pair(profile.incremental_env);
    let dirs = crate::stale_guard::output_dirs(ctx, build, &meta);
    let made = cargo::guarded_build(
        ctx,
        &placed,
        &env,
        runner.funding.as_ref(),
        (&meta, (&dirs.0, &dirs.1)),
        &compiler,
        deadline,
    )
    .ok()?;
    if !refused(&made.captured, &wrapper) || clock::now() >= deadline {
        return None;
    }
    let inputs = made.observed_inputs?.into_compiled_inputs(&BTreeSet::new());
    inputs.refusal.is_none().then_some(inputs.scripts?.digest)
}

fn command(
    ctx: &RunCtx<'_>,
    build: &fastgate_workspace::config::RustBuild,
    wrapper: &Path,
    profile: Option<&str>,
) -> Vec<String> {
    let mut words = cargo::words(&["cargo", "build", "--keep-going", "--message-format=json"]);
    if build.profile.is_none() {
        words.extend(cargo::words(&["--profile", "test"]));
    }
    words.extend(args::cargo_args(build));
    words.extend(args::cargo_target_args(&build.targets));
    if build.targets.is_default() {
        words.push("--tests".into());
    }
    // The proof must intercept the compiler even when the lane offers RAM.
    let mut words = args::test_command(ctx, words, profile);
    words.extend(crate::builds::lane::config("rustc-wrapper", wrapper));
    words
}

/// A real compiler failure, a failed script or an outside compile cannot
/// certify anything. Require the exact refusal from this invocation.
fn refused(captured: &fastgate_run::process::Captured, wrapper: &Path) -> bool {
    let Some(path) = wrapper.to_str() else {
        return false;
    };
    let Ok(text) = std::str::from_utf8(&captured.stderr) else {
        return false;
    };
    let mut errors = 0;
    let mut refused = 0;
    for line in text.lines() {
        if line.starts_with("error") {
            if !line.starts_with("error: could not compile ") {
                return false;
            }
            errors += 1;
        } else if line.contains("process didn't exit successfully:") {
            if !line.contains(path) || !line.ends_with("(exit status: 79)") {
                return false;
            }
            refused += 1;
        }
    }
    !captured.end.killed && captured.end.exit == Some(101) && errors > 0 && errors == refused
}

/// Only build dependencies of a workspace member may themselves be needed
/// before the scripts can run. Unknown path dependencies keep the pass local.
fn dependencies(meta: &Metadata) -> Option<BTreeSet<&Path>> {
    let mut packages = HashMap::new();
    for pkg in &meta.packages {
        packages.insert(pkg.manifest_path.parent()?, pkg);
    }
    let mut pending = Vec::new();
    for pkg in &meta.packages {
        for dep in &pkg.dependencies {
            if dep.kind.as_deref() == Some("build")
                && let Some(path) = dep.path.as_deref()
            {
                pending.push(path);
            }
        }
    }
    let mut include = BTreeSet::new();
    while let Some(dir) = pending.pop() {
        if include.insert(dir) {
            for dep in &packages.get(dir)?.dependencies {
                if dep.kind.as_deref() != Some("dev")
                    && let Some(path) = dep.path.as_deref()
                {
                    pending.push(path);
                }
            }
        }
    }
    Some(include)
}

fn literal(path: &Path) -> Option<String> {
    let name = path.to_str()?;
    (!name.contains(['\n', '\r'])).then(|| format!("'{}'", name.replace('\'', "'\\''")))
}

fn wrapper(ctx: &RunCtx<'_>, meta: &Metadata, inner: &Path) -> Option<PathBuf> {
    let mut script = String::from(
        r#"#!/bin/sh
prev=
for arg do
    case "$arg" in --print=*|--print|-vV) exec "$@";; esac
    if [ "$prev" = --crate-name ]; then name=$arg; fi
    prev=$arg
done
"#,
    );
    script.push_str(&format!("[ \"$1\" = {} ] || exit 78\n", literal(inner)?));
    for package in &meta.packages {
        for target in &package.targets {
            if target.kind.iter().any(|kind| kind == "custom-build") {
                let dir = literal(package.manifest_path.parent()?)?;
                let name = literal(Path::new(&target.name.replace('-', "_")))?;
                script.push_str(&format!(
                    "[ \"$CARGO_MANIFEST_DIR\" = {dir} ] && [ \"$name\" = {name} ] && exec \"$@\"\n"
                ));
            }
        }
    }
    for dependency in dependencies(meta)? {
        script.push_str(&format!(
            "[ \"$CARGO_MANIFEST_DIR\" != {} ] || exec \"$@\"\n",
            literal(dependency)?
        ));
    }
    script.push_str("exit 79\n");
    let mut file = ctx.folder.new_file("compile-scripts").ok()?;
    file.write_all(script.as_bytes()).ok()?;
    file.set_permissions(std::fs::Permissions::from_mode(0o700))
        .ok()?;
    Some(ctx.folder.path().join("compile-scripts"))
}
