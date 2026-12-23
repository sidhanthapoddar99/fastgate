//! The guests of a group: targets that name their own kinds, beside members that test the same
//! packages with Cargo's default kinds.
//!
//! Which packages a Cargo call names decides which features their dependencies get. So a call for
//! the members and another for the targets that name their kinds can each compile the same package,
//! with other features of what it depends on. Cargo's default kinds build every test of a package,
//! so when the members test each package of such a target, their call holds its tests already. In a
//! run of a member it takes them from there. In any other run it builds alone, with the features of
//! its own packages. No call of the other targets that name their kinds names its packages.
//!
//! So a guest's pass can come from either build, and the two can end differently, because a member's
//! feature reaches what both depend on. Each build has a pass of its own, and a pass answers only a
//! run that makes its build. Which one that is, the look for a pass and the runner both ask of
//! [`tests_from`](crate::runner::tests_from). One member that runs with guests is still a run of
//! one member: they all take the group's build where the folder holds it. Nobody knows that before
//! the run has its build folder, so no pass answers a guest there.
//!
//! A guest always plans the group, and is among the group's `guests` only where it takes part.

use super::{features_stay_own, group, keeping_features_apart};
use fastgate_workspace::config::{BuildSettings, RustGroup, RustShare};

/// The targets that agree on everything but packages, features and kinds.
pub(super) struct Declared {
    settings: BuildSettings,
    /// Those that take Cargo's default kinds.
    default: Vec<RustShare>,
    /// Those that name their kinds.
    named: Vec<RustShare>,
}

impl Declared {
    pub(super) fn with(settings: BuildSettings) -> Self {
        Self {
            settings,
            default: Vec::new(),
            named: Vec::new(),
        }
    }

    pub(super) fn add(&mut self, share: RustShare) {
        if share.targets.is_default() {
            self.default.push(share);
        } else {
            self.named.push(share);
        }
    }

    /// The group of the default kinds with its guests, and the group of the other targets.
    pub(super) fn groups(self) -> [RustGroup; 2] {
        let one_call = |shares| group(keeping_features_apart(shares), self.settings.clone());
        let mut host = one_call(self.default);
        let (guests, others) = self
            .named
            .into_iter()
            .partition(|share| hosts(&host, share));
        host.guests = guests;
        [host, one_call(others)]
    }
}

/// Whether the members of `host` test every package of `share`, each on the features `share` asks.
fn hosts(host: &RustGroup, share: &RustShare) -> bool {
    let tested = |package| host.packages.contains(package);
    let alike = |member| features_stay_own(member, std::slice::from_ref(share));
    share.packages.iter().all(tested)
        && features_stay_own(share, &host.shares)
        && host.shares.iter().all(alike)
}
