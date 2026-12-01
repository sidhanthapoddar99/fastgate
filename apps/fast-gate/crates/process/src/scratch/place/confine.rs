//! A Landlock policy on one thread, as a confinement outside fast-gate may set: it handles some
//! file accesses and grants them only on the paths it has learned, here the root's existing lock
//! file, so a new placement name is never one of them.

use crate::scratch::{ROOT_LOCK, RootLock};
use landlock::{
    ABI, Access, AccessFs, BitFlags, PathBeneath, PathFd, Ruleset, RulesetAttr, RulesetCreatedAttr,
    RulesetStatus,
};
use std::path::Path;

/// Runs `body` on a thread confined that way in `root`. Only that thread is confined.
pub(in crate::scratch) fn confined<T: Send + 'static>(
    root: &Path,
    handled: BitFlags<AccessFs>,
    body: impl FnOnce() -> T + Send + 'static,
) -> T {
    drop(RootLock::take(root).expect("a lock file from earlier runs"));
    let lock_file = PathFd::new(root.join(ROOT_LOCK)).expect("lock file");
    std::thread::spawn(move || {
        let handled = handled & AccessFs::from_all(ABI::V1);
        let granted = handled & AccessFs::from_file(ABI::V1);
        let status = Ruleset::default()
            .handle_access(handled)
            .and_then(|rules| rules.create())
            .and_then(|rules| rules.add_rule(PathBeneath::new(lock_file, granted)))
            .and_then(|rules| rules.restrict_self())
            .expect("Landlock policy");
        assert_eq!(
            status.ruleset,
            RulesetStatus::FullyEnforced,
            "this check needs Landlock, so it cannot pass without it"
        );
        body()
    })
    .join()
    .expect("confined thread")
}
