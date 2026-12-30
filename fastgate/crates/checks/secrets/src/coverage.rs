//! Account for a short read using only names and byte counts.

use std::collections::{BTreeMap, BTreeSet};

pub(super) type Sizes = BTreeMap<String, u64>;

/// A missing name is evidence only if the control was seen and the gap fits exactly.
pub(super) fn missing<'a>(
    sizes: &'a Sizes,
    read: u64,
    seen: &BTreeSet<&str>,
    control: &str,
) -> Option<Vec<&'a str>> {
    if !seen.contains(control) {
        return None;
    }
    let mut left = Vec::new();
    let mut accounted = 0_u64;
    for (name, &size) in sizes {
        if seen.contains(name.as_str()) {
            accounted = accounted.checked_add(size)?;
        } else {
            left.push(name.as_str());
        }
    }
    (accounted == read).then_some(left)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_byte_has_to_belong_to_a_name_and_the_control_must_return() {
        let sizes = Sizes::from([("a".into(), 7), ("b".into(), 3)]);
        let seen = BTreeSet::from(["c", "a"]);
        assert_eq!(missing(&sizes, 7, &seen, "c"), Some(vec!["b"]));
        for read in [0, 3, 6, 8, 11] {
            assert_eq!(missing(&sizes, read, &seen, "c"), None);
        }
        assert_eq!(missing(&sizes, 7, &seen, "other"), None);
        let all = BTreeSet::from(["a", "b", "c"]);
        assert_eq!(missing(&sizes, 9, &all, "c"), None);
    }
}
