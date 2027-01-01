//! The filesystems a run writes to and the free-space floor each must keep, as a ticket records
//! them. The queue reads the free space; here the policy is only data.

use fastgate_base::amount::DiskFloor;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct DiskPolicy {
    #[serde(flatten)]
    floor: DiskFloor,
    paths: BTreeSet<PathBuf>,
}

impl DiskPolicy {
    /// The floor `floor` on each of `paths`, which the caller has made absolute.
    pub fn new(floor: DiskFloor, paths: BTreeSet<PathBuf>) -> Self {
        Self { floor, paths }
    }

    /// The free space each filesystem must keep.
    pub fn floor(&self) -> DiskFloor {
        self.floor
    }

    /// The absolute paths whose filesystems the run writes to.
    pub fn paths(&self) -> &BTreeSet<PathBuf> {
        &self.paths
    }

    /// Whether this policy holds the same floor over every path `requested` names.
    pub fn covers(&self, requested: &Self) -> bool {
        self.floor == requested.floor && requested.paths.is_subset(&self.paths)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_base::amount::Amount;
    use serde_json::json;

    /// Another version of fastgate reads the queue's files too.
    #[test]
    fn a_policy_keeps_its_form_and_only_the_normal_floor_has_a_limit() {
        let policy = |floor| DiskPolicy::new(floor, BTreeSet::from([PathBuf::from("/out")]));
        let set = policy(Amount::Count(1024).into());
        let text = json!({"floor": {"count": 1024}, "paths": ["/out"]});
        assert_eq!(serde_json::to_value(&set).unwrap(), text);
        let normal = policy(DiskFloor::NORMAL);
        let text = json!({"floor": {"percent": 5}, "at_most": 40_u64 << 30, "paths": ["/out"]});
        assert_eq!(serde_json::to_value(&normal).unwrap(), text);
        for policy in [set, normal] {
            let text = serde_json::to_string(&policy).unwrap();
            assert_eq!(serde_json::from_str::<DiskPolicy>(&text).unwrap(), policy);
        }
    }
}
