//! Match the direct inventory children to exact execs of their freshly produced images.

use super::proof::Made;
use crate::contract::RustDiscoveryExec;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub(super) fn authenticate(
    expected: &BTreeSet<&Path>,
    children: &[(u32, PathBuf)],
    made: &Made,
) -> Option<Vec<RustDiscoveryExec>> {
    if children.len() != expected.len().checked_mul(2)? {
        return None;
    }
    let mut pids = BTreeSet::new();
    let mut counts = BTreeMap::new();
    let mut executions = Vec::with_capacity(children.len());
    for (pid, path) in children {
        let path = path.as_path();
        if !expected.contains(path) || !pids.insert(*pid) {
            return None;
        }
        *counts.entry(path).or_insert(0) += 1;
        let order = exec_order(made, path, *pid)?;
        executions.push(RustDiscoveryExec {
            order,
            pid: *pid,
            path: path.to_owned(),
        });
    }
    if expected.iter().any(|path| counts.get(path) != Some(&2)) {
        return None;
    }
    executions.sort_unstable_by_key(|event| event.order);
    Some(executions)
}

fn exec_order(made: &Made, path: &Path, pid: u32) -> Option<u64> {
    let mut matches = made
        .executed
        .get(path)?
        .iter()
        .filter(|(_, child)| *child == pid);
    let &(order, _) = matches.next()?;
    matches.next().is_none().then_some(order)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_owned_direct_children_can_certify_inventory_execs() {
        let a = PathBuf::from("/target/a");
        let expected = BTreeSet::from([a.as_path()]);
        let children = [(19, a.clone()), (20, a.clone())];
        let mut made = Made::default();
        made.executed
            .insert(a.clone(), vec![(8, 5), (15, 19), (16, 20)]);
        let authenticated = authenticate(&expected, &children, &made).unwrap();
        assert_eq!(
            authenticated
                .iter()
                .map(|event| event.order)
                .collect::<Vec<_>>(),
            [15, 16]
        );
        assert!(authenticate(&expected, &[(19, a.clone()), (19, a.clone())], &made).is_none());
        made.executed.get_mut(&a).unwrap().push((18, 19));
        assert!(authenticate(&expected, &children, &made).is_none());
    }
}
