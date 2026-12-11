//! How wide a Rust group's one build may run, for the parts and targets after steps whose
//! output folder funds none of their builds. Every member of a group that starts together may
//! wait for the one Cargo build the first of them makes, so that build may use the threads of
//! every member started with it, not only the share of whichever member reaches it first.
//!
//! The members started together form a pool. A member can end before the build does: its pass is
//! reused, it fails before it builds, or its budget runs out. Its threads still fund the build that
//! may be running in another member, so a pool's members keep their width after they retire, until
//! every member of the pool is shown retired. Only then can no member still run the wide build, and
//! the whole pool's width goes back to the lease at once.

use super::share::TargetShare;
use fastgate_workspace::config::JobId;
use std::collections::{BTreeMap, BTreeSet};

/// The members of one group about to start together, and the threads their one build may use:
/// the sum of their shares.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Pool {
    members: BTreeSet<JobId>,
    threads: u32,
}

/// The pools among the leaves about to start: for each group building together in this run, its
/// members in `ready` whose summed threads are more than their own share. `ready` holds the leaves
/// about to start and their shares, and `pool_of` names the group whose one build each leaf's
/// threads fund, if any.
pub(super) fn pools<K: Ord>(
    ready: &BTreeMap<JobId, u32>,
    pool_of: impl Fn(&JobId) -> Option<K>,
) -> Vec<Pool> {
    let mut started: BTreeMap<K, Pool> = BTreeMap::new();
    for (id, threads) in ready {
        if let Some(key) = pool_of(id) {
            let pool = started.entry(key).or_insert_with(|| Pool {
                members: BTreeSet::new(),
                threads: 0,
            });
            pool.members.insert(id.clone());
            pool.threads = pool.threads.saturating_add(*threads);
        }
    }
    started
        .into_values()
        .map(|mut pool| {
            pool.members.retain(|id| pool.threads > ready[id]);
            pool
        })
        .filter(|pool| pool.members.len() > 1)
        .collect()
}

/// The threads `id`'s group build may use, when it starts in one of `pools`.
pub(super) fn build_threads(pools: &[Pool], id: &JobId) -> Option<u32> {
    pools
        .iter()
        .find(|pool| pool.members.contains(id))
        .map(|pool| pool.threads)
}

/// The pools of a run whose members may still run their group's build.
#[derive(Default)]
pub(super) struct Pools(Vec<Pool>);

impl Pools {
    /// Opens the pools that just started.
    pub(super) fn open(&mut self, started: Vec<Pool>) {
        self.0.extend(started);
    }

    /// Whether `id` funds a group build that may still run, so it keeps its width once retired.
    pub(super) fn holds(&self, id: &JobId) -> bool {
        self.0.iter().any(|pool| pool.members.contains(id))
    }

    /// The members whose width goes back now that `id` settled: every member of its pool once each
    /// is shown retired or never ran, and none while any still runs or could not be shown retired.
    /// A pool that drains closes.
    pub(super) fn drain(
        &mut self,
        id: &JobId,
        shares: &BTreeMap<JobId, TargetShare>,
    ) -> Vec<JobId> {
        let Some(at) = self.0.iter().position(|pool| pool.members.contains(id)) else {
            return Vec::new();
        };
        let done = self.0[at].members.iter().all(|member| {
            matches!(
                shares.get(member),
                Some(TargetShare::Pooled { .. } | TargetShare::Returned)
            )
        });
        if !done {
            return Vec::new();
        }
        let pool = self.0.swap_remove(at);
        pool.members
            .into_iter()
            .filter(|member| matches!(shares.get(member), Some(TargetShare::Pooled { .. })))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::{Pool, Pools, build_threads, pools};
    use crate::commands::run::machine::jobs::share::TargetShare;
    use fastgate_workspace::config::JobId;
    use std::collections::{BTreeMap, BTreeSet};

    fn target(name: &str) -> JobId {
        JobId::Target(name.into())
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| (*name).to_owned()).collect()
    }

    /// The pool of each leaf, by the group that names the name it runs under.
    fn grouped(groups: &[Vec<String>]) -> impl Fn(&JobId) -> Option<usize> + '_ {
        |id| {
            let name = match id {
                JobId::Target(name) | JobId::Part { name, .. } => name,
                JobId::Step(_) | JobId::Prepare(_) => return None,
            };
            groups.iter().position(|members| members.contains(name))
        }
    }

    fn widths(ready: &BTreeMap<JobId, u32>, groups: &[Vec<String>]) -> BTreeMap<JobId, u32> {
        let pools = pools(ready, grouped(groups));
        ready
            .keys()
            .filter_map(|id| Some((id.clone(), build_threads(&pools, id)?)))
            .collect()
    }

    #[test]
    fn members_started_together_fund_their_groups_build_with_all_their_threads() {
        let ready = BTreeMap::from([
            (target("alpha"), 6),
            (target("beta"), 1),
            (target("gamma"), 1),
        ]);
        let wide = widths(&ready, &[names(&["alpha", "beta", "gamma"])]);
        assert_eq!(
            wide,
            BTreeMap::from([
                (target("beta"), 8),
                (target("gamma"), 8),
                (target("alpha"), 8)
            ])
        );
    }

    #[test]
    fn a_leaf_outside_every_group_and_a_lone_member_keep_their_own_share() {
        let ready = BTreeMap::from([
            (target("alpha"), 2),
            (target("beta"), 1),
            (target("go"), 3),
            (target("delta"), 2),
        ]);
        let groups = [names(&["alpha", "beta"]), names(&["delta", "epsilon"])];
        let wide = widths(&ready, &groups);
        assert_eq!(
            wide,
            BTreeMap::from([(target("alpha"), 3), (target("beta"), 3)]),
            "go is in no group, and delta starts without epsilon"
        );
        assert_eq!(
            pools(&ready, grouped(&groups)).len(),
            1,
            "a lone member forms no pool"
        );
    }

    #[test]
    fn two_groups_never_pool_their_threads() {
        let ready = BTreeMap::from([
            (target("a1"), 1),
            (target("a2"), 1),
            (target("b1"), 2),
            (target("b2"), 2),
        ]);
        let groups = [names(&["a1", "a2"]), names(&["b1", "b2"])];
        let wide = widths(&ready, &groups);
        assert_eq!(wide[&target("a1")], 2);
        assert_eq!(wide[&target("b2")], 4);
    }

    #[test]
    fn a_part_counts_under_the_name_it_runs_as() {
        let part = JobId::Part {
            parent: "suite".into(),
            name: "alpha".into(),
        };
        let ready = BTreeMap::from([(part.clone(), 1), (target("beta"), 1)]);
        let wide = widths(&ready, &[names(&["alpha", "beta"])]);
        assert_eq!(wide[&part], 2);
    }

    fn pool(members: &[&str], threads: u32) -> Pool {
        Pool {
            members: members.iter().map(|name| target(name)).collect(),
            threads,
        }
    }

    /// A member that ends before the build keeps its width while another member may still run
    /// the build at the pool's width; the pool gives every width back only once all are retired.
    #[test]
    fn a_pool_gives_its_width_back_only_once_every_member_is_retired() {
        let mut open = Pools::default();
        open.open(vec![pool(&["alpha", "beta", "gamma"], 3)]);
        let mut shares = BTreeMap::from([
            (target("alpha"), TargetShare::Started { width: 1 }),
            (target("beta"), TargetShare::Pooled { width: 1 }),
            (target("gamma"), TargetShare::Started { width: 1 }),
        ]);
        assert!(open.holds(&target("beta")));
        assert!(
            open.drain(&target("beta"), &shares).is_empty(),
            "alpha may still build"
        );
        shares.insert(target("gamma"), TargetShare::Pooled { width: 1 });
        assert!(
            open.drain(&target("gamma"), &shares).is_empty(),
            "alpha may still build"
        );
        shares.insert(target("alpha"), TargetShare::Pooled { width: 1 });
        let back: BTreeSet<_> = open.drain(&target("alpha"), &shares).into_iter().collect();
        assert_eq!(back, ["alpha", "beta", "gamma"].map(target).into());
        assert!(!open.holds(&target("alpha")), "a drained pool closes");
    }

    /// A member that could not be shown retired may still be running the build, so its pool keeps
    /// every member's width for the rest of the run; one that never launched counts as gone.
    #[test]
    fn a_stranded_member_keeps_its_pool_held_and_an_unlaunched_one_does_not() {
        let mut open = Pools::default();
        open.open(vec![
            pool(&["alpha", "beta"], 2),
            pool(&["delta", "zeta"], 2),
        ]);
        let shares = BTreeMap::from([
            (
                target("alpha"),
                TargetShare::Stranded {
                    width: 1,
                    why: "unproved".into(),
                },
            ),
            (target("beta"), TargetShare::Pooled { width: 1 }),
            (target("delta"), TargetShare::Returned),
            (target("zeta"), TargetShare::Pooled { width: 1 }),
        ]);
        assert!(open.drain(&target("beta"), &shares).is_empty());
        assert!(open.holds(&target("beta")));
        assert_eq!(open.drain(&target("zeta"), &shares), [target("zeta")]);
        assert!(open.drain(&target("gamma"), &shares).is_empty(), "no pool");
    }
}
