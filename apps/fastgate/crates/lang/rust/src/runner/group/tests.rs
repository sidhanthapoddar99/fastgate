use super::*;
use crate::runner::cargo::Artifact;
use fastgate_workspace::config::RustShare;
use serde_json::json;

/// `a` has a library and an integration test; `b` a library alone.
pub(super) fn metadata() -> Metadata {
    serde_json::from_value(json!({
        "packages": [
            {"id": "a-id", "name": "a", "version": "0.1.0", "manifest_path": "/w/a/Cargo.toml",
             "targets": [{"name": "a", "kind": ["lib"], "test": true},
                         {"name": "it", "kind": ["test"], "test": true}]},
            {"id": "b-id", "name": "b", "version": "0.1.0", "manifest_path": "/w/b/Cargo.toml",
             "targets": [{"name": "b", "kind": ["lib"], "test": true}]}
        ],
        "workspace_default_members": [],
        "workspace_root": "/w",
        "target_directory": "/w/target"
    }))
    .expect("metadata")
}

pub(super) fn kinds(lib: bool, tests: bool) -> RustTargets {
    RustTargets {
        lib,
        tests,
        ..RustTargets::default()
    }
}

pub(super) fn share(
    name: &str,
    package: &str,
    targets: RustTargets,
    features: &[&str],
) -> RustShare {
    RustShare {
        name: name.into(),
        packages: vec![package.into()],
        features: features.iter().map(|f| (*f).to_owned()).collect(),
        targets,
    }
}

pub(super) fn group(shares: Vec<RustShare>) -> RustGroup {
    let targets = shares.iter().fold(RustTargets::default(), |all, share| {
        kinds(
            all.lib || share.targets.lib,
            all.tests || share.targets.tests,
        )
    });
    RustGroup {
        members: shares.iter().map(|share| share.name.clone()).collect(),
        packages: shares.iter().flat_map(|s| s.packages.clone()).collect(),
        features: shares.iter().flat_map(|s| s.features.clone()).collect(),
        targets,
        shares,
    }
}

/// The whole group's call, made by the member at `index`.
pub(super) fn call(group: &RustGroup, index: usize) -> call::Call<'_> {
    call::Call {
        packages: group.packages.clone(),
        features: group.features.clone(),
        targets: group.targets.clone(),
        share: &group.shares[index],
    }
}

/// A library's test harness of `package`, built with `features`.
pub(super) fn artifact(package: &str, name: &str, features: &[&str]) -> Artifact {
    serde_json::from_value(json!({
        "package_id": package,
        "manifest_path": "/w/Cargo.toml",
        "target": {"name": name, "kind": ["lib"]},
        "profile": {"test": true},
        "executable": null,
        "features": features,
    }))
    .expect("artifact")
}

fn messages(finished: bool, artifacts: Vec<Artifact>, broken: &[&str]) -> BuildMessages {
    let mut messages = BuildMessages::default();
    messages.finished = Some(finished);
    messages.artifacts = artifacts;
    messages.broken = broken.iter().map(|id| (*id).to_owned()).collect();
    messages
}

/// `a` tests its library with its feature `x`, and `b` its library with `z`.
fn featured() -> RustGroup {
    group(vec![
        share("a", "a", kinds(true, false), &["a/x"]),
        share("b", "b", kinds(true, false), &["b/z"]),
    ])
}

/// What the group's build gives `a`, the group's first member.
fn judged<'m>(
    group: &RustGroup,
    metadata: &'m Metadata,
    parsed: &mut BuildMessages,
) -> Outcome<'m> {
    let own: BTreeSet<String> = ["a-id".to_owned()].into();
    let finished = parsed.finished == Some(true);
    let targets = group.shares[0].targets.clone();
    judge(&call(group, 0), metadata, &own, &targets, finished, parsed)
}

fn fault(outcome: Outcome<'_>) -> String {
    match outcome {
        Outcome::Fault(why) => why,
        other => panic!("not an error: {other:?}"),
    }
}

fn alone(outcome: Outcome<'_>) -> String {
    match outcome {
        Outcome::Alone(why) => why,
        other => panic!("not alone: {other:?}"),
    }
}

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

#[test]
fn a_finished_build_gives_the_target_its_own_tests_with_its_features_on() {
    let (metadata, group) = (metadata(), featured());
    let built = vec![artifact("a-id", "a", &["x"]), artifact("b-id", "b", &["z"])];
    let mut parsed = messages(true, built, &[]);
    assert_eq!(judged(&group, &metadata, &mut parsed), Outcome::Take);
    let kept: Vec<&str> = parsed
        .artifacts
        .iter()
        .map(|a| a.package_id.as_str())
        .collect();
    assert_eq!(kept, ["a-id"], "only the target's own tests");
}

#[test]
fn a_finished_build_that_left_the_targets_feature_off_is_an_error() {
    let (metadata, group) = (metadata(), featured());
    let built = vec![artifact("a-id", "a", &[]), artifact("b-id", "b", &["z"])];
    let why = fault(judged(&group, &metadata, &mut messages(true, built, &[])));
    assert!(why.contains("feature `a/x` off"), "{why}");
}

#[test]
fn a_finished_build_without_a_test_cargo_always_builds_is_an_error() {
    let (metadata, group) = (metadata(), featured());
    let built = vec![artifact("b-id", "b", &["z"])];
    let why = fault(judged(&group, &metadata, &mut messages(true, built, &[])));
    assert!(why.contains("did not report the test `a`"), "{why}");
}

/// Other targets' features can reach the target's package through Cargo's feature rules, so its
/// own build says whether the package compiles.
#[test]
fn a_target_whose_package_broke_with_other_targets_features_on_builds_alone() {
    let (metadata, group) = (metadata(), featured());
    let why = alone(judged(
        &group,
        &metadata,
        &mut messages(false, vec![], &["a-id"]),
    ));
    assert!(why.contains("`a`") && why.contains("`b/z`"), "{why}");
}

#[test]
fn a_target_whose_package_broke_with_only_its_own_features_on_fails() {
    let metadata = metadata();
    let group = group(vec![
        share("a", "a", kinds(true, false), &["a/x"]),
        share("b", "b", kinds(true, false), &[]),
    ]);
    let outcome = judged(&group, &metadata, &mut messages(false, vec![], &["a-id"]));
    assert_eq!(outcome, Outcome::Failed(vec!["a"]));
}

#[test]
fn a_target_the_failed_build_never_reached_builds_alone_and_one_it_reached_takes_its_tests() {
    let (metadata, group) = (metadata(), featured());
    let why = alone(judged(
        &group,
        &metadata,
        &mut messages(false, vec![], &["b-id"]),
    ));
    assert!(why.contains("before it reached"), "{why}");
    let built = vec![artifact("a-id", "a", &["x"])];
    let outcome = judged(&group, &metadata, &mut messages(false, built, &["b-id"]));
    assert_eq!(outcome, Outcome::Take);
}

#[test]
fn a_call_that_turns_another_targets_feature_on_in_the_targets_package_is_an_error() {
    let metadata = metadata();
    let group = group(vec![
        share("a", "a", kinds(true, false), &["a/x"]),
        share("again", "a", kinds(true, false), &["a/w"]),
    ]);
    let built = vec![artifact("a-id", "a", &["w", "x"])];
    let why = fault(judged(&group, &metadata, &mut messages(true, built, &[])));
    assert!(why.contains("`a/w`"), "{why}");
}
