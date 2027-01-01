//! What a warning costs, in a unit that two of them can be held against each other in.

use serde::{Deserialize, Serialize};

/// A measured amount: the bytes written, the time taken, or the number of files it is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cost {
    Bytes(u64),
    Ms(u64),
    Files(u64),
}

impl Cost {
    /// The amount and the word of its unit.
    pub const fn parts(self) -> (u64, &'static str) {
        match self {
            Self::Bytes(n) => (n, "bytes"),
            Self::Ms(n) => (n, "ms"),
            Self::Files(n) => (n, "files"),
        }
    }

    /// The cost of these parts; `None` for a unit that fastgate does not know.
    pub fn of_parts(amount: u64, unit: &str) -> Option<Self> {
        [Self::Bytes(amount), Self::Ms(amount), Self::Files(amount)]
            .into_iter()
            .find(|cost| cost.parts().1 == unit)
    }

    /// Whether this is at least twice what it was. Two units say nothing about each other.
    pub fn doubled_since(self, then: Self) -> bool {
        let ((now, unit), (was, other)) = (self.parts(), then.parts());
        unit == other && was > 0 && now >= was.saturating_mul(2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cost_has_doubled_only_in_its_own_unit() {
        let was = Cost::Bytes(2_000);
        assert!(Cost::Bytes(4_000).doubled_since(was));
        assert!(!Cost::Bytes(3_999).doubled_since(was));
        assert!(!Cost::Files(9_000).doubled_since(was));
        assert!(!Cost::Ms(5).doubled_since(Cost::Ms(0)));
    }

    #[test]
    fn a_cost_comes_back_from_its_parts() {
        for cost in [Cost::Bytes(7), Cost::Ms(8), Cost::Files(9)] {
            let (amount, unit) = cost.parts();
            assert_eq!(Cost::of_parts(amount, unit), Some(cost));
        }
        assert_eq!(Cost::of_parts(1, "kg"), None);
    }
}
