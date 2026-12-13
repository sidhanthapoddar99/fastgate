//! The Cargo command-line words a target's build settings give, one copy for the test build, the
//! doctest pass and the package listing.

use fastgate_workspace::config::{RustBuild, RustTargets};

/// The same Cargo build inputs for the Rust targets and the doctest pass.
pub(super) fn cargo_args(build: &RustBuild, profile_flag: &str) -> Vec<String> {
    let mut args = cargo_selection_args(build);
    if let Some(dir) = &build.target_dir {
        args.extend(["--target-dir".into(), dir.clone()]);
    }
    if let Some(profile) = &build.profile {
        args.extend([profile_flag.into(), profile.clone()]);
    }
    args
}

pub(super) fn cargo_selection_args(build: &RustBuild) -> Vec<String> {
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

pub(super) fn cargo_target_args(targets: &RustTargets) -> impl Iterator<Item = String> + '_ {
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

/// Single hook for build-lane `build.build-dir` overrides: every Cargo call (`cargo metadata`,
/// `cargo test`, `cargo test --doc`) and `stale_guard::output_dirs` read this one place.
pub(crate) fn build_dir_override(
    _ctx: &fastgate_run::contract::RunCtx<'_>,
    _settings: &RustBuild,
) -> Option<std::path::PathBuf> {
    None
}

/// `--config build.build-dir=…` words matching [`build_dir_override`] for `cargo metadata` and
/// test builds.
pub(super) fn build_dir_config_args(
    ctx: &fastgate_run::contract::RunCtx<'_>,
    settings: &RustBuild,
) -> Vec<String> {
    build_dir_override(ctx, settings)
        .and_then(|dir| dir.to_str().map(str::to_owned))
        .map(|dir| {
            let escaped = dir.replace('\\', "\\\\").replace('"', "\\\"");
            vec!["--config".into(), format!("build.build-dir=\"{escaped}\"")]
        })
        .unwrap_or_default()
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
