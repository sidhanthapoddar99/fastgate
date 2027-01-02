//! The one Cargo call a target's group build makes, and the proof that it gave the target the
//! features the target asked for.
//!
//! Cargo's kind flags apply to every package of a call, so a member that names fewer kinds than
//! another can be given a test harness it never runs. The call takes every kind a member names only
//! when, by Cargo's metadata, that gives no member a harness its own kinds would not. Otherwise it
//! is the call of the members that name the target's own kinds, as the group's call was before
//! kinds merged. Every member reads the same metadata and the same group, so all of them make the
//! same choice, and the target's reused pass is keyed by every input of that choice.
//!
//! A guest of the group names its own kinds, and the members' call takes Cargo's default ones. It
//! makes that same call beside a member that runs, where Cargo's metadata says the call builds every
//! test the guest names, and else no call of the group. [`tests_from`] says which, to the runner and
//! to the look for a stored pass.

use super::{Unit, expected};
use crate::builds::group::extend_once;
use crate::cargo_files::is_library;
use crate::metadata::runner::Metadata;
use crate::runner::cargo::Artifact;
use fastgate_run::contract::RunCtx;
use fastgate_run::language::TestsFrom;
use fastgate_workspace::config::{BuildSettings, RustBuild, RustGroup, RustShare, RustTargets};
use std::collections::BTreeSet;

/// The packages, features and target kinds of one group call, and the share of the target that
/// makes it.
pub(in crate::runner) struct Call<'g> {
    pub packages: Vec<String>,
    pub features: Vec<String>,
    pub targets: RustTargets,
    /// The share of the target that makes the call.
    pub share: &'g RustShare,
    /// The agreed build settings shared by every member of the group.
    pub build_settings: BuildSettings,
}

/// Which build gives a guest its tests in this run, by the `group` it plans, the packages and kinds
/// it names and Cargo's metadata. `None` for a target that is no guest.
pub(crate) fn tests_from(
    group: &RustGroup,
    (packages, targets): (&[String], &RustTargets),
    metadata: &Metadata,
) -> Option<TestsFrom> {
    let beside = !group.guests.is_empty();
    group.guest.then(|| match group.only_held {
        _ if !beside || !holds(metadata, packages, targets) => TestsFrom::OwnBuild,
        true => TestsFrom::HeldBuild,
        false => TestsFrom::GroupBuild,
    })
}

/// The call the target `ctx.target` of `group` makes, or `None` for a guest that takes its tests
/// from its own build.
pub(super) fn of<'g>(
    ctx: &RunCtx<'_>,
    metadata: &Metadata,
    group: &'g RustGroup,
) -> Option<(Call<'g>, bool)> {
    let named = |shares: &'g [RustShare]| shares.iter().find(|share| share.name == ctx.target);
    if group.guest {
        let share = named(&group.guests)?;
        let from = tests_from(group, (&share.packages, &share.targets), metadata)?;
        return (from != TestsFrom::OwnBuild).then(|| (whole(group, share), false));
    }
    let share = named(&group.shares)?;
    let (call, narrowed) = for_share(metadata, group, share);
    if narrowed {
        ctx.launcher.note(
            "fastgate: every target kind of the group would build a test that a member does not \
             run, so this target builds with the members that name its own kinds",
        );
    }
    Some((call, narrowed))
}

/// The group call that `build` would make under `group`, without a runner context.
pub(in crate::runner) fn for_build<'g>(
    metadata: &Metadata,
    build: &RustBuild,
    group: &'g RustGroup,
) -> Option<Call<'g>> {
    if group.guest {
        let share = find_share(&group.guests, build)?;
        let from = tests_from(group, (&share.packages, &share.targets), metadata)?;
        return (from != TestsFrom::OwnBuild).then(|| whole(group, share));
    }
    let share = find_share(&group.shares, build)?;
    Some(for_share(metadata, group, share).0)
}

/// The share in `shares` belonging to `build`, matching a narrowed target whose packages are a
/// subset of its declared share too.
fn find_share<'g>(shares: &'g [RustShare], build: &RustBuild) -> Option<&'g RustShare> {
    if let [only] = shares {
        return Some(only);
    }
    shares
        .iter()
        .find(|s| s.packages == build.packages && s.targets == build.targets)
        .or_else(|| {
            shares.iter().find(|s| {
                s.targets == build.targets
                    && build.packages.iter().all(|pkg| s.packages.contains(pkg))
            })
        })
}

/// The call for member `share` of `group`, and whether it narrowed to members with `share`'s kinds.
fn for_share<'g>(
    metadata: &Metadata,
    group: &'g RustGroup,
    share: &'g RustShare,
) -> (Call<'g>, bool) {
    if !widens(metadata, group) {
        return (whole(group, share), false);
    }
    let mut call = Call {
        packages: Vec::new(),
        features: Vec::new(),
        targets: share.targets.clone(),
        share,
        build_settings: group.build_settings.clone(),
    };
    for other in group
        .shares
        .iter()
        .filter(|other| other.targets == share.targets)
    {
        extend_once(&mut call.packages, &other.packages);
        extend_once(&mut call.features, &other.features);
    }
    (call, true)
}

/// The call that builds the whole `group`, made for the target of `share`.
fn whole<'g>(group: &RustGroup, share: &'g RustShare) -> Call<'g> {
    Call {
        packages: group.packages.clone(),
        features: group.features.clone(),
        targets: group.targets.clone(),
        share,
        build_settings: group.build_settings.clone(),
    }
}

/// Whether Cargo's default kinds build every test the guest names, whatever the features. A name
/// that no test of its packages has is a no, because Cargo's own error says what is wrong with it.
fn holds(metadata: &Metadata, packages: &[String], targets: &RustTargets) -> bool {
    let Some(own) = exact(metadata, packages) else {
        return false;
    };
    let tests = expected(metadata, &own, targets);
    let is_test = |unit: &Unit, name: &String| unit.name == *name && unit.kind == ["test"];
    let has = |name: &String| tests.iter().any(|unit| is_test(unit, name));
    tests.iter().all(|unit| unit.required)
        && (!targets.lib || tests.iter().any(|unit| is_library(&unit.kind)))
        && targets.named.iter().all(has)
}

/// Whether the group's kinds give some member a test harness its own kinds would not, or whether
/// that cannot be told because a member's packages are not each one package of the metadata.
fn widens(metadata: &Metadata, group: &RustGroup) -> bool {
    if group
        .shares
        .iter()
        .all(|share| share.targets == group.targets)
    {
        return false;
    }
    group.shares.iter().any(|share| {
        let Some(own) = exact(metadata, &share.packages) else {
            return true;
        };
        let mine: BTreeSet<Unit> = expected(metadata, &own, &share.targets)
            .into_iter()
            .collect();
        expected(metadata, &own, &group.targets)
            .into_iter()
            .any(|unit| !mine.contains(&unit))
    })
}

/// The package IDs `specs` name, when each names exactly one package.
fn exact(metadata: &Metadata, specs: &[String]) -> Option<BTreeSet<String>> {
    specs
        .iter()
        .map(|spec| metadata.exactly(spec).map(|package| package.id.clone()))
        .collect()
}

impl Call<'_> {
    /// Only the shares that contributed extra packages to this call. A guest uses the
    /// build without adding packages, and a narrowed call leaves out other target kinds.
    pub(super) fn built_with(&self, group: &RustGroup, narrowed: bool) -> Vec<String> {
        let mine: BTreeSet<_> = self
            .share
            .packages
            .iter()
            .map(|p| RustBuild::package_spec(p).0)
            .collect();
        group
            .shares
            .iter()
            .filter(|other| !narrowed || other.targets == self.share.targets)
            .filter(|other| {
                other
                    .packages
                    .iter()
                    .any(|p| !mine.contains(RustBuild::package_spec(p).0))
            })
            .map(|other| other.name.clone())
            .collect()
    }

    /// Whether `targets` are some of the kinds this call builds by default, so that a test it built,
    /// or could not build, may be one that they do not name.
    pub(super) fn builds_beyond(&self, targets: &RustTargets) -> bool {
        self.targets.is_default() && !targets.is_default()
    }

    /// The call's features that the target did not ask for: other members'.
    pub(super) fn others(&self) -> Vec<&str> {
        self.features
            .iter()
            .filter(|feature| !self.share.features.contains(feature))
            .map(String::as_str)
            .collect()
    }
}

/// The first feature of the call, as `package/feature`, that turns on in one of the target's own
/// packages but that the target did not ask for.
pub(super) fn foreign<'c>(
    call: &'c Call<'_>,
    metadata: &Metadata,
    own: &BTreeSet<String>,
) -> Option<&'c str> {
    let names: BTreeSet<&str> = own
        .iter()
        .filter_map(|id| metadata.find(id).map(|package| package.name.as_str()))
        .collect();
    call.others().into_iter().find(|feature| {
        feature
            .split_once('/')
            .is_none_or(|(package, _)| names.contains(package))
    })
}

/// The first of the target's own features, as `package/feature`, that a test it takes from the
/// build was built without.
pub(super) fn left_off<'c>(
    call: &'c Call<'_>,
    metadata: &Metadata,
    own: &BTreeSet<String>,
    artifacts: &[Artifact],
) -> Option<&'c str> {
    // Only a single-package share has its features rewritten as package/feature.
    // For several packages or Cargo defaults the original flags went to Cargo intact.
    if call.share.packages.len() != 1 {
        return None;
    }
    let tests: Vec<&Artifact> = artifacts
        .iter()
        .filter(|artifact| artifact.is_test() && own.contains(&artifact.package_id))
        .collect();
    call.share
        .features
        .iter()
        .find(|wanted| {
            let Some((package, feature)) = wanted.split_once('/') else {
                return true;
            };
            tests
                .iter()
                .filter(|artifact| {
                    metadata
                        .find(&artifact.package_id)
                        .is_some_and(|found| found.name == package)
                })
                .any(|artifact| !artifact.has_feature(feature))
        })
        .map(String::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::group::tests::{artifact, call, group, kinds, metadata, share};

    #[test]
    fn kinds_merge_only_where_no_member_gains_a_test_it_does_not_run() {
        let metadata = metadata();
        // `b` names only its library and has nothing else to test.
        let merges = group(vec![
            share("a", "a", kinds(true, true), &[]),
            share("b", "b", kinds(true, false), &[]),
        ]);
        assert!(!widens(&metadata, &merges));
        // `a` names only its library, but `--tests` would build its integration test.
        let widened = group(vec![
            share("a", "a", kinds(true, false), &[]),
            share("b", "b", kinds(true, true), &[]),
        ]);
        assert!(widens(&metadata, &widened));
        // A package Cargo's metadata does not name exactly cannot be checked.
        let unknown = group(vec![
            share("a", "a", kinds(true, true), &[]),
            share("c", "c", kinds(true, false), &[]),
        ]);
        assert!(widens(&metadata, &unknown));
        let same = group(vec![
            share("a", "nowhere", kinds(true, false), &[]),
            share("b", "b", kinds(true, false), &[]),
        ]);
        assert!(!widens(&metadata, &same), "equal kinds need no check");
    }

    #[test]
    fn a_feature_the_build_left_off_in_the_targets_own_tests_is_named() {
        let metadata = metadata();
        let group = group(vec![
            share("a", "a", kinds(true, false), &["a/x", "a/y"]),
            share("b", "b", kinds(true, false), &["b/z"]),
        ]);
        let call = call(&group, 0);
        let own: BTreeSet<String> = ["a-id".to_owned()].into();
        let full = [
            artifact("a-id", "a", &["x", "y"]),
            artifact("b-id", "b", &[]),
        ];
        assert_eq!(left_off(&call, &metadata, &own, &full), None);
        let short = [artifact("a-id", "a", &["x"]), artifact("b-id", "b", &["z"])];
        assert_eq!(left_off(&call, &metadata, &own, &short), Some("a/y"));
    }

    #[test]
    fn another_targets_feature_of_the_targets_own_package_is_named() {
        let metadata = metadata();
        let own: BTreeSet<String> = ["a-id".to_owned()].into();
        let apart = group(vec![
            share("a", "a", kinds(true, false), &["a/x"]),
            share("b", "b", kinds(true, false), &["b/z"]),
        ]);
        assert_eq!(apart.shares[0].name, "a");
        assert_eq!(foreign(&call(&apart, 0), &metadata, &own), None);
        assert_eq!(call(&apart, 0).others(), ["b/z"]);
        let shared = group(vec![
            share("a", "a", kinds(true, false), &["a/x"]),
            share("again", "a", kinds(true, false), &["a/w"]),
        ]);
        assert_eq!(foreign(&call(&shared, 0), &metadata, &own), Some("a/w"));
    }

    /// [`metadata`] where `a` also has a program, whose tests its manifest switches off.
    fn with_program() -> Metadata {
        let mut metadata = metadata();
        let program = serde_json::json!({"name": "tool", "kind": ["bin"], "test": false});
        let program = serde_json::from_value(program).expect("a target");
        metadata.packages[0].targets.push(program);
        metadata
    }

    #[test]
    fn a_guest_takes_the_members_call_only_where_it_surely_has_every_test_the_guest_names() {
        let named = |name: &str| RustTargets {
            named: vec![name.into()],
            ..RustTargets::default()
        };
        let tests_and_bins = RustTargets {
            bins: true,
            ..kinds(false, true)
        };
        let of = |metadata: &Metadata, package: &str, targets| {
            holds(metadata, &[package.to_owned()], &targets)
        };
        let ask = |metadata: &Metadata, targets| of(metadata, "a", targets);
        let plain = metadata();
        assert!(ask(&plain, kinds(true, false)) && ask(&plain, named("it")));
        assert!(ask(&plain, kinds(false, true)));
        assert!(!ask(&plain, named("nowhere")), "no such test");
        assert!(!ask(&with_program(), tests_and_bins), "its tests are off");
        assert!(ask(&with_program(), kinds(false, true)));
        let mut off = metadata();
        off.packages[0].targets[0].test = false;
        off.packages[0].targets[1].required_features = vec!["x".into()];
        assert!(!ask(&off, kinds(true, false)) && !ask(&off, named("it")));
        assert!(!of(&plain, "nowhere", kinds(true, false)));
    }

    /// The runner makes its call by this answer, and a stored pass answers by it.
    #[test]
    fn a_guests_build_is_known_before_the_run_but_where_the_folder_decides() {
        let metadata = metadata();
        let guest = share("g", "a", kinds(true, false), &[]);
        let host = group(vec![share("a", "a", RustTargets::default(), &[])]);
        let from = |(guests, only_held): (&[RustShare], bool), targets: &RustTargets| {
            let group = RustGroup {
                guests: guests.to_vec(),
                only_held,
                guest: true,
                ..host.clone()
            };
            tests_from(&group, (&guest.packages, targets), &metadata)
        };
        let beside = std::slice::from_ref(&guest);
        let lib = &guest.targets;
        assert_eq!(from((beside, false), lib), Some(TestsFrom::GroupBuild));
        assert_eq!(from((beside, true), lib), Some(TestsFrom::HeldBuild));
        for only_held in [false, true] {
            let alone = Some(TestsFrom::OwnBuild);
            assert_eq!(from((&[], only_held), lib), alone, "no member runs");
            let unknown = RustTargets {
                named: vec!["nowhere".into()],
                ..RustTargets::default()
            };
            assert_eq!(
                from((beside, only_held), &unknown),
                alone,
                "a test may lack"
            );
        }
        let member = (&guest.packages[..], &guest.targets);
        assert_eq!(tests_from(&host, member, &metadata), None, "no guest");
    }
}
