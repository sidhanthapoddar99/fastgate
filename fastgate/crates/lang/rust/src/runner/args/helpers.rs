//! Cargo puts sibling programs in the profile folder under their plain names.
//! Integration tests keep those paths at compile time. Keep the final programs
//! of competing builds apart, leaving the intermediate build cache shared.

use super::super::{args, held, shared};
use crate::metadata::runner::{Metadata, Package};
use fastgate_run::contract::RunCtx;
use fastgate_workspace::config::{RunKind, RustBuild};
use std::path::{Path, PathBuf};

fn contains(packages: &[String], package: &Package) -> bool {
    packages.is_empty()
        || packages.iter().any(|spec| {
            spec == &package.id
                || crate::builds::group::name_of(spec).is_none_or(|name| name == package.name)
        })
}

/// A member manifest and its workspace manifest can place binaries in the
/// same folder even when the project uses both spellings.
fn in_workspace(ctx: &RunCtx<'_>, metadata: &Metadata, build: &RustBuild) -> bool {
    let path = ctx.root.join(&build.manifest_declared);
    path.parent() == Some(&metadata.workspace_root)
        || metadata
            .packages
            .iter()
            .any(|package| package.manifest_path == path)
}

/// Look at the declared groups even when this run selects only one of them.
/// A shared Cargo call uses the same placement for all its members.
fn competing(ctx: &RunCtx<'_>, build: &RustBuild, metadata: &Metadata, words: &[String]) -> bool {
    let calls = || {
        ctx.config.runs.values().filter_map(|run| {
            let RunKind::Rust(test) = &run.kind else {
                return None;
            };
            let other = &test.build;
            (!test.doc_only
                && args::integration(&other.targets)
                && (other.manifest_declared == build.manifest_declared
                    || in_workspace(ctx, metadata, other))
                && other.profile == build.profile
                && other.target_dir == build.target_dir)
                .then_some(other)
        })
    };
    if !calls().any(|other| !other.features.is_empty()) {
        return false;
    }
    let own = args::packages(words);
    metadata.packages.iter().any(|package| {
        if !contains(&own, package)
            || !crate::metadata::has_helpers(
                package.targets.iter().map(|target| target.kind.as_slice()),
            )
        {
            return false;
        }
        let mut variants = calls().filter(|other| contains(&other.packages, package));
        let Some(first) = variants.next() else {
            return false;
        };
        variants.any(|other| other.features != first.features)
    })
}

/// Packages and test names come and go when a group shares its Cargo call.
/// Only build options and wrappers distinguish the resulting programs. The
/// stale guard already rechecks the compiler when toolchains change.
fn key(ctx: &RunCtx<'_>, build: &RustBuild, words: &[String]) -> String {
    let mut options = Vec::new();
    let mut args = words.iter();
    while let Some(word) = args.next() {
        match word.as_str() {
            "--features" | "--profile" | "--target" => {
                options.push(word.clone());
                options.extend(args.next().cloned());
            }
            "--no-default-features" | "--all-features" => options.push(word.clone()),
            _ => {}
        }
    }
    shared::key(
        &held::profile_key(build),
        (Path::new(""), Path::new("")),
        &options,
        &ctx.run.wrap,
        &ctx.run.env,
        &Default::default(),
    )
}

/// Preserve the intermediate build cache when Cargo exposes it separately.
pub(in crate::runner) fn command(
    ctx: &RunCtx<'_>,
    build: &RustBuild,
    metadata: &Metadata,
    words: &[String],
    profile: Option<&str>,
    (target, cache): (&mut PathBuf, &mut PathBuf),
) -> fastgate_diag::Result<Vec<String>> {
    let mut argv = args::test_command(ctx, words.to_vec(), profile);
    let named = |flag: &str| words.iter().any(|word| word == flag);
    if !named("--tests") && !named("--test") && (named("--lib") || named("--bins")) {
        return Ok(argv);
    }
    if !competing(ctx, build, metadata, words) {
        return Ok(argv);
    }
    if metadata.build_directory.is_some() && target == cache {
        argv.extend(crate::builds::lane::config("build-dir", cache));
    }
    if args::build_dir_override(ctx).is_some() {
        target.clone_from(cache);
    }
    *target = crate::builds::old::helper_folder(target, &key(ctx, build, words))?;
    if metadata.build_directory.is_none() {
        // Before build.build-dir, the final folder holds the whole build.
        cache.clone_from(target);
    }
    let path = target.to_string_lossy().into_owned();
    if let Some(i) = argv.iter().position(|word| word == "--target-dir") {
        argv[i + 1] = path;
    } else {
        argv.extend(["--target-dir".into(), path]);
    }
    Ok(argv)
}
