//! One Cargo build for every target of a group: the whole group's declared packages in one
//! `cargo test --no-run`, and each target's own test binaries taken from what Cargo reported.
//!
//! `cargo test` stops starting new crates after the first that fails to compile, so a failed
//! build says little about the crates it never reached. A target whose own package reported a
//! compile error fails with the build error, unless the call also turned on other targets'
//! features, which can reach that package through Cargo's feature rules, or takes Cargo's default
//! kinds where the target names fewer; then it builds alone, so another target's feature or test
//! never fails it. A target with every test built takes them. Any other
//! target of a failed build builds alone, so a broken crate of another target never fails it. A
//! finished build that lacks a test Cargo always builds, or that left off a feature the target
//! asked for in one of its own tests, is an error, never a pass, and so is a call that turns
//! another target's feature on in the target's own package.

mod call;
pub(super) use call::for_build;
pub(crate) use call::tests_from;

use super::cargo::{self, Artifact, Build, BuildMessages, BuiltTarget};
use super::held::Held;
use super::{Planned, incomplete, shared};
use crate::cargo_files::is_library;
use crate::jobs::Funding;
use crate::metadata::runner::{Metadata, Target};
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_run::contract::{Built, RunCtx};
use fastgate_run::judge::tool_error::ToolError;
use fastgate_workspace::config::{RustBuild, RustGroup, RustTargets};
use std::collections::BTreeSet;

/// The target's test binaries from the group's build, or `None` when the target must build alone,
/// with the reason written to its log. `funding` says how wide the run funds the build, when wider
/// than the target's own share.
pub(super) fn build(
    ctx: &RunCtx<'_>,
    (settings, group, own): (&RustBuild, &RustGroup, &BTreeSet<String>),
    planned: &Planned<'_>,
    libdir: &std::path::Path,
    funding: Option<&Funding>,
) -> fastgate_diag::Result<Option<BuiltTarget>> {
    let (metadata, deadline) = (planned.metadata, planned.deadline);
    let planned_call = {
        let _plan = fastgate_base::trace::target_span("build_plan", ctx.target);
        call::of(ctx, metadata, group).map(|(call, narrowed)| {
            let words = command(settings, &call);
            let dirs = crate::stale_guard::output_dirs(ctx, settings, metadata);
            (call, narrowed, words, dirs)
        })
    };
    let Some((call, narrowed, words, (mut target_dir, build_dir))) = planned_call else {
        ctx.launcher
            .note("fastgate: no build of the group is sure to have every test of this target");
        return Ok(None);
    };
    // Asked before the build only when the answer decides it, because it can ask the compiler.
    let held = || Held::of(ctx, settings, &words, planned, &build_dir);
    if group.only_held && !held().is_some_and(|held| held.is_there()) {
        ctx.launcher
            .note("fastgate: this build folder does not hold the target's whole build");
        return Ok(None);
    }
    // The held-build hint is keyed by the configured folder, as it is at lookup.
    let mut build_dir = build_dir.clone();
    let argv = super::args::helpers::command(
        ctx,
        settings,
        metadata,
        &words,
        planned.profile_config,
        (&mut target_dir, &mut build_dir),
    )?;
    let extra_env = shared::incremental_env_pair(planned.incremental_env);
    // Alone in this run, the target has nobody to leave Cargo's answer to.
    let shared_out = if !group.is_shared() || group.only_held && group.guests.is_empty() {
        let made = cargo::guarded_build(
            ctx,
            &argv,
            &extra_env,
            funding,
            (metadata, (&target_dir, &build_dir)),
            planned.compiler,
            deadline,
        )?;
        shared::Built {
            made,
            shared_build: None,
            recorded: false,
        }
    } else {
        shared::build(
            ctx,
            &argv,
            &extra_env,
            funding,
            metadata,
            (&target_dir, &build_dir),
            planned.compiler,
            deadline,
        )?
    };
    let (mut parsed, finished) = cargo::judged(ctx, &shared_out.made.captured)?;
    // This is the declared build itself. A failure in an unselected member is
    // still a failed build, and rebuilding fewer packages could hide it.
    if !finished && !group.is_shared() && !group.only_held {
        return Ok(Some(BuiltTarget {
            build: cargo::failed_build(ctx, &parsed, &shared_out.made.captured),
            built: Built::default(),
        }));
    }
    let mut held_by = Vec::new();
    if finished && let Some(held) = held() {
        if shared_out.shared_build.is_none() {
            held.keep();
        }
        held_by = held.signs();
    }
    // The owner sees the complete list before selection drops the other members' programs.
    let rebuilt = parsed.group_programs(metadata, &shared_out);
    let build = match judge(
        &call,
        metadata,
        own,
        &settings.targets,
        finished,
        &mut parsed,
    ) {
        Outcome::Take => parsed.ready(ctx, planned, libdir, shared_out.made.files)?,
        Outcome::Alone(why) => {
            if !finished {
                held().inspect(Held::forget);
            }
            ctx.launcher.note(&why);
            return Ok(None);
        }
        Outcome::Failed(broken) => {
            let error = parsed.first_error(|package| own.contains(package));
            failed(ctx, &broken, error)
        }
        Outcome::Fault(why) => return Err(incomplete(ctx, why)),
    };
    let others = crate::stale_guard::other_members(metadata, own);
    let observed = shared_out.made.observed_inputs;
    let compiled_inputs = observed.map(|read| read.into_compiled_inputs(&others));
    if finished {
        let _ = planned.asked.set(super::Asked {
            packages: call.packages.clone(),
            features: call.features.clone(),
            others,
        });
    }
    Ok(Some(BuiltTarget {
        build,
        built: Built {
            // The group of a part can be the whole build of its one target.
            mode: Some(match super::part::declared(settings, ctx.target) {
                Some(_) if !group.is_shared() => cargo::WHOLE,
                _ => cargo::GROUP,
            }),
            built_with: call.built_with(group, narrowed),
            shared: shared_out.shared_build,
            rebuilt,
            stale_guard: shared_out.made.stale_guard,
            compiled_inputs,
            held_by,
            ..Built::default()
        },
    }))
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
        // Cargo's default kinds leave out a test that its manifest switches off.
        if call.builds_beyond(targets) && !missing.is_empty() {
            return Outcome::Alone(
                "fastgate: the target's whole build leaves out the test this run asks for"
                    .to_owned(),
            );
        }
    } else if let Some(outcome) = unfinished(call, metadata, (own, targets), &missing, parsed) {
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
    (own, targets): (&BTreeSet<String>, &RustTargets),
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
    // The broken test may be one that the target does not name, so its package says nothing here.
    let broken = if call.builds_beyond(targets) {
        Vec::new()
    } else {
        broken
    };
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
pub(super) fn command(settings: &RustBuild, call: &call::Call<'_>) -> Vec<String> {
    let shared = RustBuild {
        packages: call.packages.clone(),
        features: call.features.clone(),
        targets: call.targets.clone(),
        group: None,
        settings: call.build_settings.clone(),
        ..settings.clone()
    };
    let mut args = cargo::words(&["cargo", "test", "--no-run", "--message-format=json"]);
    args.extend(super::args::cargo_args(&shared));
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
    let by_default = targets.is_default() || targets.tests;
    by_default && target.test && (is_library(&target.kind) || TESTABLE.contains(&kind.as_str()))
        || named(targets, &target.kind, &target.name)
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
    targets.lib && is_library(kind)
        || targets.bins && kind.first().is_some_and(|kind| kind == "bin")
        || kind.first().is_some_and(|kind| kind == "test")
            && targets.named.iter().any(|n| n == name)
}

const TESTABLE: [&str; 4] = ["bin", "test", "bench", "example"];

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
