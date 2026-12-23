//! The call of a group's guest: a target that names its own kinds, while the group's members test
//! its packages with Cargo's default kinds.
//!
//! Beside a member of the run, the guest makes the members' own call, so Cargo is asked once for
//! both. Without one, it asks for the members' packages and features with its own kinds, so the
//! packages it needs have the features the build folder holds them with, and only tests of those
//! kinds are built. Where Cargo's metadata says that a call would lack a test of the guest, or
//! would build one that no target asks for, the guest makes the other call, or one of its own
//! packages alone. The features its tests are built with never depend on who else runs, because
//! its reused pass does not say who did.

use super::{Call, exact, whole};
use crate::metadata::runner::Metadata;
use crate::runner::group::{Unit, expected, library};
use fastgate_workspace::config::{RustGroup, RustShare, RustTargets};
use std::collections::BTreeSet;

/// The call that `share`, a guest of `group`, makes.
pub(super) fn call<'g>(
    metadata: &Metadata,
    group: &'g RustGroup,
    share: &'g RustShare,
) -> Call<'g> {
    let members = whole(group, share);
    let beside = group
        .members
        .iter()
        .any(|name| group.selected.contains(name));
    let own_kinds = adds_nothing(metadata, group, share);
    if holds(metadata, share) && (beside || !own_kinds) {
        return members;
    }
    let own = Call {
        targets: share.targets.clone(),
        ..members
    };
    if own_kinds {
        return own;
    }
    Call {
        packages: share.packages.clone(),
        features: share.features.clone(),
        ..own
    }
}

/// Whether Cargo's default kinds build every test the guest names, whatever the features. Only
/// Cargo can say what is wrong with a kind that names no test, so that is no.
fn holds(metadata: &Metadata, share: &RustShare) -> bool {
    let Some(own) = exact(metadata, &share.packages) else {
        return false;
    };
    let tests = expected(metadata, &own, &share.targets);
    let test = |name: &String| {
        let is = |unit: &Unit| unit.name == *name && unit.kind.iter().any(|kind| kind == "test");
        tests.iter().any(is)
    };
    tests.iter().all(|unit| unit.required)
        && (!share.targets.lib || tests.iter().any(|unit| library(&unit.kind)))
        && share.targets.named.iter().all(test)
}

/// Whether the guest's kinds, asked of every package of the group, build no test but the guest's
/// own and those the members' call builds.
fn adds_nothing(metadata: &Metadata, group: &RustGroup, share: &RustShare) -> bool {
    let (Some(own), Some(all)) = (
        exact(metadata, &share.packages),
        exact(metadata, &group.packages),
    ) else {
        return false;
    };
    let units = |targets: &RustTargets| -> BTreeSet<Unit> {
        expected(metadata, &all, targets).into_iter().collect()
    };
    let members = units(&group.targets);
    units(&share.targets)
        .iter()
        .all(|unit| own.contains(&unit.package) || members.contains(unit))
}

#[cfg(test)]
mod tests;
