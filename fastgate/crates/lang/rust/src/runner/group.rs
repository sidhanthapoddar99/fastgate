//! One Cargo build for every target of a group: the whole group's declared packages in one
//! `cargo test --no-run`, and each target's own test binaries taken from what Cargo reported.
//!
//! `cargo test` stops starting new crates after the first that fails to compile, so a failed
//! build says little about the crates it never reached. A target whose own package reported a
//! compile error fails with the build error, unless the call also turned on other targets'
//! features, which can reach that package through Cargo's feature rules; then it builds alone, so
//! another target's feature never fails it. A target with every test built takes them. Any other
//! target of a failed build builds alone, so a broken crate of another target never fails it. A
//! finished build that lacks a test Cargo always builds, or that left off a feature the target
//! asked for in one of its own tests, is an error, never a pass, and so is a call that turns
//! another target's feature on in the target's own package.

mod call;

use super::cargo::{self, Artifact, Build, BuildMessages};
use super::{Planned, incomplete, shared};
use crate::jobs::Funding;
use crate::metadata::runner::{Metadata, Target};
use fastgate_diag::{Diagnostic, StaleBuildGuard, codes::run as code};
use fastgate_run::contract::{CompiledInputs, RunCtx, SharedBuild};
use fastgate_run::judge::tool_error::ToolError;
use fastgate_workspace::config::{RustBuild, RustGroup, RustTargets};
use std::collections::BTreeSet;

pub(super) struct GroupBuild {
    pub build: Build,
    pub shared: Option<SharedBuild>,
    pub stale_guard: Option<StaleBuildGuard>,
    pub compiled_inputs: Option<CompiledInputs>,
}

/// The target's test binaries from the group's build, or `None` when the target must build alone,
/// with the reason written to its log. `funding` says how wide the run funds the build, when wider
/// than the target's own share.
pub(super) fn build(
    ctx: &RunCtx<'_>,
    settings: &RustBuild,
    group: &RustGroup,
    planned: &Planned<'_>,
    stream: (
        &super::pool::slots::Member,
        Option<&super::cargo::Stream<'_>>,
    ),
    funding: Option<&Funding>,
) -> fastgate_diag::Result<Option<GroupBuild>> {
    let (metadata, deadline) = (planned.metadata, planned.deadline);
    let (call, funding, argv, target_dir, build_dir, own) = {
        let _plan = fastgate_base::trace::target_span("build_plan", ctx.target);
        let call = call::of(ctx, metadata, group)?;
        let funding = funded(&call, funding);
        let argv = super::args::test_command(ctx, command(settings, &call), planned.profile_config);
        let (target_dir, build_dir) = crate::stale_guard::output_dirs(ctx, settings, metadata);
        // Asked before the build: Cargo's answer can need a command whose retirement proof covers
        // the whole process tree, which cases started while Cargo builds would then be part of.
        let own: BTreeSet<String> = metadata
            .picked(ctx, settings, deadline)?
            .into_keys()
            .cloned()
            .collect();
        (call, funding, argv, target_dir, build_dir, own)
    };
    let quiet = stream.1.map(|stream| stream.quiet);
    let extra_env = shared::incremental_env_pair(planned.incremental_env);
    let shared_out = shared::build(
        ctx,
        &argv,
        &extra_env,
        funding,
        metadata,
        (&target_dir, &build_dir),
        planned.compiler,
        stream,
        deadline,
    )?;
    let built = shared_out.captured;
    let shared_build = shared_out.shared_build;
    let stale_guard = shared_out.stale_guard;
    let compiled_inputs = shared_out
        .observed_inputs
        .map(|obs| obs.into_compiled_inputs(&crate::stale_guard::other_members(metadata, &own)));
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
    if !finished {
        super::had_room(ctx, &built)?;
    }
    match judge(
        &call,
        metadata,
        &own,
        &settings.targets,
        finished,
        &mut parsed,
    ) {
        Outcome::Take => parsed.ready(ctx, metadata, quiet, deadline).map(|build| {
            Some(GroupBuild {
                build,
                shared: shared_build,
                stale_guard,
                compiled_inputs,
            })
        }),
        Outcome::Alone(why) => {
            ctx.launcher.note(&why);
            Ok(None)
        }
        Outcome::Failed(broken) => {
            let error = parsed.first_error(|package| own.contains(package));
            Ok(Some(GroupBuild {
                build: failed(ctx, &broken, error),
                shared: shared_build,
                stale_guard,
                compiled_inputs,
            }))
        }
        Outcome::Fault(why) => Err(incomplete(ctx, why)),
    }
}

/// What funds the target's call beyond its own share. The run funds a group's one build with every
/// member's threads, and a split group makes no such build: each of its calls takes a lock of its
/// own, so they could run side by side, each as wide as the whole group. Only what funds a build
/// outside the group stays, an output folder's, whose ledger keeps its builds one at a time.
fn funded<'f>(call: &call::Call<'_>, funding: Option<&'f Funding>) -> Option<&'f Funding> {
    if call.split {
        funding.and_then(Funding::outside_group)
    } else {
        funding
    }
}

/// What the group's build gives the target.
#[derive(Debug, PartialEq, Eq)]
enum Outcome<'m> {
    /// The target takes its tests from the build.
    Take,
    /// The target builds alone, for the reason the log is given.
    Alone(String),
    /// These of the target's own packages did not compile.
    Failed(Vec<&'m str>),
    /// The build cannot judge the target: an error, never a pass.
    Fault(String),
}

/// What the group's build gives the target, from Cargo's report of it, and the target's own test
/// artifacts kept in `parsed`. `finished` says whether Cargo finished the build.
fn judge<'m>(
    call: &call::Call<'_>,
    metadata: &'m Metadata,
    own: &BTreeSet<String>,
    targets: &RustTargets,
    finished: bool,
    parsed: &mut BuildMessages,
) -> Outcome<'m> {
    if let Some(feature) = call::foreign(call, metadata, own) {
        return Outcome::Fault(format!(
            "Cargo's group build turned on `{feature}`, which another target asked for, in the \
             target's own package"
        ));
    }
    let missing = missing(metadata, own, targets, parsed);
    if finished {
        if let Some(unit) = missing.iter().find(|unit| unit.required) {
            return Outcome::Fault(format!(
                "Cargo's group build did not report the test `{}`",
                unit.name
            ));
        }
    } else if let Some(outcome) = unfinished(call, metadata, own, &missing, parsed) {
        return outcome;
    }
    parsed
        .artifacts
        .retain(|artifact| !artifact.is_test() || takes(own, targets, artifact));
    if let Some(feature) = call::left_off(call, metadata, own, &parsed.artifacts) {
        return Outcome::Fault(format!(
            "Cargo's group build left the target's feature `{feature}` off"
        ));
    }
    Outcome::Take
}

/// What a build Cargo did not finish gives the target, or `None` when every test of the target
/// was built, so it takes them.
fn unfinished<'m>(
    call: &call::Call<'_>,
    metadata: &'m Metadata,
    own: &BTreeSet<String>,
    missing: &[Unit],
    parsed: &BuildMessages,
) -> Option<Outcome<'m>> {
    let broken: Vec<&str> = parsed
        .broken
        .keys()
        .filter(|package| own.contains(*package))
        .filter_map(|id| metadata.find(id).map(|package| package.name.as_str()))
        .collect();
    let others = call.others();
    if !broken.is_empty() && others.is_empty() {
        return Some(Outcome::Failed(broken));
    }
    if !broken.is_empty() {
        return Some(Outcome::Alone(format!(
            "fastgate: Cargo's group build did not compile {} with other targets' features on \
             ({}), which can reach it through Cargo's feature rules",
            ticked(&broken),
            ticked(&others)
        )));
    }
    (!missing.is_empty()).then(|| {
        Outcome::Alone(
            "fastgate: the group's Cargo build failed before it reached this target's tests"
                .to_owned(),
        )
    })
}

/// The names, each in backticks, joined by commas.
fn ticked(names: &[&str]) -> String {
    names
        .iter()
        .map(|name| format!("`{name}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The group's one Cargo command: the target's own settings with the call's packages, features
/// and target kinds.
fn command(settings: &RustBuild, call: &call::Call<'_>) -> Vec<String> {
    let shared = RustBuild {
        packages: call.packages.clone(),
        features: call.features.clone(),
        targets: call.targets.clone(),
        group: None,
        settings: call.build_settings.clone(),
        ..settings.clone()
    };
    let mut args = cargo::words(&["cargo", "test", "--no-run", "--message-format=json"]);
    args.extend(super::args::cargo_args(&shared, "--profile"));
    args.extend(super::args::cargo_target_args(&shared.targets));
    args
}

/// One test harness the target's own build would make.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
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
fn failed(ctx: &RunCtx<'_>, broken: &[&str], error: Option<ToolError>) -> Build {
    let names = ticked(broken);
    Build::Failed(ToolError::explain(
        error,
        Diagnostic::error(
            &code::TARGET_FAILED,
            format!(
                "target `{}`: Cargo failed to build the tests ({names} did not compile)",
                ctx.target
            ),
        ),
    ))
}

#[cfg(test)]
mod tests;
