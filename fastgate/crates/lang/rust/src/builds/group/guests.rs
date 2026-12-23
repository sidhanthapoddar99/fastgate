//! The guests of a group: targets that name their own kinds, beside members that test the same
//! packages with Cargo's default kinds.
//!
//! Which packages a Cargo call names decides which features their dependencies get. So a call for
//! the members and another for the targets that name their kinds can each compile the same package,
//! with other features of what it depends on. Cargo's default kinds build every test of a package,
//! so when the members test each package of such a target, their call holds its tests already. It
//! takes them from there, and no call of the targets that name their kinds names its packages.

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
        let (mut guests, others) = self
            .named
            .into_iter()
            .partition::<Vec<_>, _>(|share| hosts(&host, share));
        // Beside one member with the same packages, a target builds alone with the same features.
        if let [only] = host.shares.as_slice() {
            guests.retain(|guest| !same(&guest.packages, &only.packages));
        }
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

fn same(a: &[String], b: &[String]) -> bool {
    a.iter().all(|package| b.contains(package)) && b.iter().all(|package| a.contains(package))
}
