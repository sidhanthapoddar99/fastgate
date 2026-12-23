//! The one Cargo call a target's group build makes, and the proof that it gave the target the
//! features the target asked for.
//!
//! Cargo's kind flags apply to every package of a call, so a member that names fewer kinds than
//! another can be given a test harness it never runs. The call takes every kind a member names only
//! when, by Cargo's metadata, that gives no member a harness its own kinds would not. Otherwise it
//! is the call of the members that name the target's own kinds, as the group's call was before
//! kinds merged. Every member reads the same metadata and the same group, so all of them make the
//! same choice, and the target's reused pass is keyed by every input of that choice. The call of a
//! group's guest is in [`guest`].

mod guest;

use super::{Unit, expected};
use crate::builds::group::extend_once;
use crate::metadata::runner::Metadata;
use crate::runner::cargo::Artifact;
use fastgate_run::contract::RunCtx;
use fastgate_workspace::config::{BuildSettings, RustGroup, RustShare, RustTargets};
use std::collections::BTreeSet;

/// The packages, features and target kinds of one group call, and the share of the target that
/// makes it.
pub(super) struct Call<'g> {
    pub packages: Vec<String>,
    pub features: Vec<String>,
    pub targets: RustTargets,
    /// The share of the target that makes the call.
    pub share: &'g RustShare,
    /// The agreed build settings shared by every member of the group.
    pub build_settings: BuildSettings,
}

/// The call the target `ctx.target` of `group` makes.
pub(super) fn of<'g>(
    ctx: &RunCtx<'_>,
    metadata: &Metadata,
    group: &'g RustGroup,
) -> fastgate_diag::Result<Call<'g>> {
    let named = |shares: &'g [RustShare]| shares.iter().find(|share| share.name == ctx.target);
    if let Some(share) = named(&group.guests) {
        return Ok(guest::call(metadata, group, share));
    }
    let share = named(&group.shares).ok_or_else(|| {
        crate::runner::incomplete(ctx, "the target is not a member of its group's build")
    })?;
    if !widens(metadata, group) {
        return Ok(whole(group, share));
    }
    ctx.launcher.note(
        "fastgate: every target kind of the group would build a test that a member does not \
         run, so this target builds with the members that name its own kinds",
    );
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
    Ok(call)
}

/// The call that builds the whole `group`, made for the target of `share`.
pub(super) fn whole<'g>(group: &RustGroup, share: &'g RustShare) -> Call<'g> {
    Call {
        packages: group.packages.clone(),
        features: group.features.clone(),
        targets: group.targets.clone(),
        share,
        build_settings: group.build_settings.clone(),
    }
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
}
