//! One Cargo build for every target of a group: the whole group's declared packages in one
//! `cargo test --no-run`, and each target's own test binaries taken from what Cargo reported.
//!
//! `cargo test` stops starting new crates after the first that fails to compile, so a failed
//! build says little about the crates it never reached. A target whose own package reported a
//! compile error fails with the build error. A target with every test built takes them. Any
//! other target of a failed build builds alone, so a broken crate of another target never fails
//! it. A finished build that lacks a test Cargo always builds is an error, never a pass.

use super::cargo::{self, Artifact, Build, BuildMessages};
use super::{incomplete, placed, shared};
use crate::metadata::runner::{Metadata, Target};
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_run::contract::RunCtx;
use fastgate_workspace::config::{RustBuild, RustGroup, RustTargets};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::Instant;

/// The target's test binaries from the group's build, or `None` when the build failed before it
/// reached the target's own tests, so the target must build alone. `jobs` is the compiler job
/// count the run funds the build with, when it is wider than the target's own share.
pub(super) fn build(
    ctx: &RunCtx<'_>,
    settings: &RustBuild,
    group: &RustGroup,
    metadata: &Metadata,
    stream: (
        &super::pool::slots::Member,
        Option<&super::cargo::Stream<'_>>,
    ),
    jobs: Option<u32>,
    deadline: Instant,
) -> fastgate_diag::Result<Option<Build>> {
    let argv = placed(ctx, command(settings, group));
    let env = width(jobs, ctx.run.env.get(JOBS).map(String::as_str));
    let outputs = outputs(ctx, settings, metadata);
    // Asked before the build: Cargo's answer can need a command whose retirement proof covers
    // the whole process tree, which cases started while Cargo builds would then be part of.
    let own: BTreeSet<String> = metadata
        .picked(ctx, settings, deadline)?
        .into_keys()
        .cloned()
        .collect();
    let quiet = stream.1.map(|stream| stream.quiet);
    let built = shared::build(ctx, &argv, &env, &outputs, stream, deadline)?;
    cargo::log_lines(ctx, &built.stderr);
    if built.end.killed {
        return Err(incomplete(ctx, "Cargo exceeded the Rust target deadline"));
    }
    let mut parsed = cargo::parse_build(ctx, &built.stdout)?;
    let finished = match (built.end.exit, parsed.finished) {
        (Some(0), Some(true)) => true,
        (Some(101), Some(false)) => false,
        _ => {
            return Err(incomplete(
                ctx,
                "Cargo's build report and exit status did not agree",
            ));
        }
    };
    let missing = missing(metadata, &own, &settings.targets, &parsed);
    if finished {
        if let Some(unit) = missing.iter().find(|unit| unit.required) {
            return Err(incomplete(
                ctx,
                format!(
                    "Cargo's group build did not report the test `{}`",
                    unit.name
                ),
            ));
        }
    } else {
        let broken: Vec<&str> = parsed
            .broken
            .iter()
            .filter(|package| own.contains(*package))
            .filter_map(|id| metadata.find(id).map(|package| package.name.as_str()))
            .collect();
        if !broken.is_empty() {
            return Ok(Some(failed(ctx, &broken)));
        }
        if !missing.is_empty() {
            return Ok(None);
        }
    }
    parsed
        .artifacts
        .retain(|artifact| !artifact.is_test() || takes(&own, &settings.targets, artifact));
    parsed.ready(ctx, metadata, quiet, deadline).map(Some)
}

/// The group's one Cargo command: the target's own settings with every member's packages and the
/// target kinds the members declare.
pub(super) fn command(settings: &RustBuild, group: &RustGroup) -> Vec<String> {
    let shared = RustBuild {
        packages: group.packages.clone(),
        targets: group.targets.clone(),
        group: None,
        ..settings.clone()
    };
    let mut args = cargo::words(&["cargo", "test", "--no-run", "--message-format=json"]);
    args.extend(super::args::cargo_args(&shared, "--profile"));
    args.extend(super::args::cargo_target_args(&shared.targets));
    args
}

const JOBS: &str = "CARGO_BUILD_JOBS";

/// The job count the group's build runs with: what the run funds, or less when the target's own
/// variables ask for fewer. Nothing when the run funds nothing beyond the target's share, so the
/// target's own count stands.
fn width(funded: Option<u32>, configured: Option<&str>) -> Vec<(String, String)> {
    let Some(funded) = funded else {
        return Vec::new();
    };
    let asked = configured
        .and_then(|value| value.parse::<u32>().ok())
        .filter(|jobs| *jobs > 0);
    let jobs = asked.map_or(funded, |asked| asked.min(funded)).max(1);
    vec![(JOBS.to_owned(), jobs.to_string())]
}

/// The folder Cargo writes the group's outputs to.
fn outputs(ctx: &RunCtx<'_>, settings: &RustBuild, metadata: &Metadata) -> PathBuf {
    if let Some(fastgate_run::placement::Placement::Ram(path)) = ctx.placement {
        return path.clone();
    }
    let cwd = ctx.run.cwd.as_deref().unwrap_or(ctx.root);
    settings
        .target_dir
        .as_ref()
        .map_or_else(|| metadata.target_directory.clone(), |dir| cwd.join(dir))
}

/// One test harness the target's own build would make.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Unit {
    pub package: String,
    pub name: String,
    pub kind: Vec<String>,
    /// Cargo builds it whatever the features, so a finished build that lacks it is a fault.
    pub required: bool,
}

/// The test harnesses of the target's packages and kinds that Cargo's messages do not name.
fn missing(
    metadata: &Metadata,
    own: &BTreeSet<String>,
    targets: &RustTargets,
    parsed: &BuildMessages,
) -> Vec<Unit> {
    let built: BTreeSet<(&str, &str, &[String])> = parsed
        .artifacts
        .iter()
        .filter(|artifact| artifact.is_test())
        .map(|artifact| {
            (
                artifact.package_id.as_str(),
                artifact.target.name.as_str(),
                artifact.target.kind.as_slice(),
            )
        })
        .collect();
    expected(metadata, own, targets)
        .into_iter()
        .filter(|unit| !built.contains(&(&unit.package, &unit.name, &unit.kind)))
        .collect()
}

/// Every test harness the target's packages and kinds give, as Cargo's metadata lists them.
pub(super) fn expected(
    metadata: &Metadata,
    own: &BTreeSet<String>,
    targets: &RustTargets,
) -> Vec<Unit> {
    metadata
        .packages
        .iter()
        .filter(|package| own.contains(&package.id))
        .flat_map(|package| {
            package
                .targets
                .iter()
                .filter(|target| selects(targets, target))
                .map(|target| Unit {
                    package: package.id.clone(),
                    name: target.name.clone(),
                    kind: target.kind.clone(),
                    required: target.test && target.required_features.is_empty(),
                })
        })
        .collect()
}

/// Whether the target kinds select a package target as a test harness.
fn selects(targets: &RustTargets, target: &Target) -> bool {
    let Some(kind) = target.kind.first() else {
        return false;
    };
    if targets.is_default() || targets.tests {
        return target.test && (library(&target.kind) || TESTABLE.contains(&kind.as_str()));
    }
    named(targets, &target.kind, &target.name)
}

/// Whether the target keeps a test artifact of the group's build.
pub(super) fn takes(own: &BTreeSet<String>, targets: &RustTargets, artifact: &Artifact) -> bool {
    own.contains(&artifact.package_id)
        && (targets.is_default()
            || targets.tests
            || named(targets, &artifact.target.kind, &artifact.target.name))
}

/// Whether explicitly named kinds take a target of this kind and name.
fn named(targets: &RustTargets, kind: &[String], name: &str) -> bool {
    targets.lib && library(kind)
        || targets.bins && kind.first().is_some_and(|kind| kind == "bin")
        || kind.first().is_some_and(|kind| kind == "test")
            && targets.named.iter().any(|n| n == name)
}

const TESTABLE: [&str; 4] = ["bin", "test", "bench", "example"];

fn library(kind: &[String]) -> bool {
    kind.iter().any(|kind| {
        matches!(
            kind.as_str(),
            "lib" | "rlib" | "dylib" | "proc-macro" | "cdylib" | "staticlib"
        )
    })
}

/// The target's failure: Cargo reported a compile error in one of its own packages.
fn failed(ctx: &RunCtx<'_>, broken: &[&str]) -> Build {
    let names = broken
        .iter()
        .map(|name| format!("`{name}`"))
        .collect::<Vec<_>>()
        .join(", ");
    Build::Failed(Diagnostic::error(
        &code::TARGET_FAILED,
        format!(
            "target `{}`: Cargo failed to build the tests ({names} did not compile)",
            ctx.target
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::width;

    #[test]
    fn the_group_build_takes_the_funded_jobs_unless_the_target_asks_for_fewer() {
        let jobs = |funded, configured| width(funded, configured).first().map(|(_, v)| v.clone());
        assert_eq!(jobs(None, Some("2")), None);
        assert_eq!(jobs(Some(8), None).as_deref(), Some("8"));
        assert_eq!(jobs(Some(8), Some("3")).as_deref(), Some("3"));
        assert_eq!(jobs(Some(4), Some("16")).as_deref(), Some("4"));
        assert_eq!(jobs(Some(4), Some("0")).as_deref(), Some("4"));
        assert_eq!(jobs(Some(4), Some("many")).as_deref(), Some("4"));
        assert_eq!(width(Some(4), None)[0].0, "CARGO_BUILD_JOBS");
    }
}
