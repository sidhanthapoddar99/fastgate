//! The Cargo command-line words a target's build settings give, one copy for the test build, the
//! doctest pass and the package listing.

use crate::metadata::runner::Metadata;
use fastgate_workspace::config::{RustBuild, RustTargets};

pub(super) mod helpers;

/// A call may build the programs that its integration tests start.
pub(crate) fn integration(targets: &RustTargets) -> bool {
    targets.is_default() || targets.tests || !targets.named.is_empty()
}

/// The same Cargo build inputs for the Rust targets and the doctest pass.
pub(super) fn cargo_args(build: &RustBuild) -> Vec<String> {
    let mut args = cargo_selection_args(build);
    if let Some(dir) = &build.target_dir {
        args.extend(["--target-dir".into(), dir.clone()]);
    }
    if let Some(profile) = &build.profile {
        args.extend(["--profile".into(), profile.clone()]);
    }
    args
}

pub(crate) fn cargo_selection_args(build: &RustBuild) -> Vec<String> {
    let mut args = vec![
        "--locked".into(),
        "--manifest-path".into(),
        build.manifest.clone(),
    ];
    for package in &build.packages {
        args.extend(["-p".into(), package.clone()]);
    }
    if !build.features.is_empty() {
        args.extend(["--features".into(), build.features.join(",")]);
    }
    args
}

/// The packages that Cargo's words `argv` name. None when they ask for all of them.
pub(super) fn packages(argv: &[String]) -> Vec<String> {
    let named = argv.windows(2).filter(|two| two[0] == "-p");
    named.map(|two| two[1].clone()).collect()
}

pub(crate) fn cargo_target_args(targets: &RustTargets) -> impl Iterator<Item = String> + '_ {
    [
        (targets.lib, "--lib"),
        (targets.bins, "--bins"),
        (targets.tests, "--tests"),
    ]
    .into_iter()
    .filter(|(selected, _)| *selected)
    .map(|(_, flag)| flag.to_owned())
    .chain(
        targets
            .named
            .iter()
            .flat_map(|name| ["--test".into(), name.clone()]),
    )
}

/// Cargo's build folder when fastgate chose one apart from the final outputs: every `cargo metadata`
/// and `stale_guard::output_dirs` read it here, and the builds get it with the lane's other words.
pub(crate) fn build_dir_override(
    ctx: &fastgate_run::contract::RunCtx<'_>,
) -> Option<std::path::PathBuf> {
    match ctx.placement {
        Some(fastgate_run::placement::Placement::Lane(lane)) => {
            Some(crate::builds::lane::build_dir(&lane.dir))
        }
        _ => None,
    }
}

/// `--config build.build-dir=…` words matching [`build_dir_override`] for `cargo metadata`.
pub(super) fn build_dir_config_args(ctx: &fastgate_run::contract::RunCtx<'_>) -> Vec<String> {
    build_dir_override(ctx)
        .map(|dir| crate::builds::lane::config("build-dir", &dir).to_vec())
        .unwrap_or_default()
}

/// Match only the selectors sent to Cargo. Build records keep the original words.
pub(super) fn qualify<'a>(
    metadata: &Metadata,
    root: &std::path::Path,
    words: &'a [String],
) -> std::borrow::Cow<'a, [String]> {
    if words.iter().take_while(|s| *s != "--").any(|s| s == "-p")
        && let Some(locked) = metadata.locked(root)
    {
        let members = metadata
            .packages
            .iter()
            .map(|p| (&*p.name, &*p.version, &*p.id));
        return crate::metadata::lockfile::qualify(words, members, locked);
    }
    std::borrow::Cow::Borrowed(words)
}

/// Place Cargo's profile config before the harness's own arguments.
pub(super) fn test_command(
    ctx: &fastgate_run::contract::RunCtx<'_>,
    mut argv: Vec<String>,
    config: Option<&str>,
) -> Vec<String> {
    if let Some(path) = config {
        argv.splice(2..2, ["--config".into(), path.into()]);
    }
    super::placed(ctx, argv)
}
