use super::*;
use crate::runner::group::tests::{group, kinds, metadata, share};
use serde_json::json;

/// `a` and `b` are tested with Cargo's default kinds, and `it` names its kinds for `a`.
fn hosting(targets: RustTargets, selected: &[&str]) -> RustGroup {
    let mut hosting = group(vec![
        share("a", "a", RustTargets::default(), &["a/x"]),
        share("b", "b", RustTargets::default(), &[]),
    ]);
    hosting.guests = vec![share("it", "a", targets, &["a/x"])];
    hosting.selected = selected.iter().map(|name| (*name).to_owned()).collect();
    hosting
}

/// The packages and the kinds the guest asks for.
fn asked(metadata: &Metadata, group: &RustGroup) -> (Vec<String>, RustTargets) {
    let call = call(metadata, group, &group.guests[0]);
    assert_eq!(call.features, ["a/x"]);
    (call.packages, call.targets)
}

fn named(test: &str) -> RustTargets {
    RustTargets {
        named: vec![test.into()],
        ..RustTargets::default()
    }
}

fn both() -> Vec<String> {
    vec!["a".into(), "b".into()]
}

/// [`metadata`] with the target `at` of `package` changed by `change`.
fn changed(package: &str, at: usize, change: serde_json::Value) -> Metadata {
    let mut changed = metadata();
    let package = changed.packages.iter_mut().find(|p| p.name == package);
    let target = &mut package.expect("the package").targets[at];
    match change {
        serde_json::Value::Bool(on) => target.test = on,
        features => target.required_features = serde_json::from_value(features).expect("names"),
    }
    changed
}

#[test]
fn a_guest_makes_the_members_call_beside_one_and_asks_its_own_kinds_without() {
    let (metadata, targets) = (metadata(), named("it"));
    let beside = hosting(targets.clone(), &["b", "it"]);
    assert_eq!(asked(&metadata, &beside), (both(), RustTargets::default()));
    let without = hosting(targets.clone(), &["it"]);
    assert_eq!(asked(&metadata, &without), (both(), targets));
}

/// The members' call would leave these out, or leave Cargo's error unsaid.
#[test]
fn a_test_that_the_default_kinds_may_leave_out_is_asked_for_by_name() {
    let off = changed("a", 1, json!(false));
    let gated = changed("a", 1, json!(["x"]));
    let unknown = metadata();
    for (metadata, test) in [(&off, "it"), (&gated, "it"), (&unknown, "nowhere")] {
        let group = hosting(named(test), &["a", "it"]);
        assert_eq!(asked(metadata, &group), (both(), named(test)));
    }
}

/// `--lib` would build a test of `b`'s library, which `b` switches off.
#[test]
fn a_kind_that_adds_a_test_to_a_member_is_never_asked_of_its_package() {
    let (lib, b_off) = (kinds(true, false), changed("b", 0, json!(false)));
    let group = hosting(lib.clone(), &["it"]);
    assert_eq!(asked(&b_off, &group), (both(), RustTargets::default()));
    let mut neither = b_off;
    neither.packages[0].targets[0].test = false;
    for selected in [&["a", "it"][..], &["it"]] {
        let group = hosting(lib.clone(), selected);
        assert_eq!(asked(&neither, &group), (vec!["a".into()], lib.clone()));
    }
}
