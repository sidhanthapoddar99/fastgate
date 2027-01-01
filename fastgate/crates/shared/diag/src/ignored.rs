//! A warning or a suggestion that somebody set aside, and when it stops being so.

use crate::Cost;
use serde::{Deserialize, Serialize};

/// Who ignores an entry, since when and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ignored {
    pub reason: String,
    /// The name that Git has for that person. Never an email.
    pub by: Option<String>,
    /// The day, such as `2027-01-31`.
    pub on: String,
    /// What it cost that day, when that was measured.
    pub cost: Option<Cost>,
}

impl Ignored {
    /// What it cost then and what it costs `now`, when that is at least twice as much. Then the
    /// entry is open again, because the reason was given for the smaller cost.
    pub fn outgrown(&self, now: Option<Cost>) -> Option<(Cost, Cost)> {
        let (then, now) = (self.cost?, now?);
        now.doubled_since(then).then_some((then, now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn twice_the_cost_opens_it_again() {
        let ignored = |cost| Ignored {
            reason: "known".into(),
            by: None,
            on: "2027-01-01".into(),
            cost,
        };
        let (two, four) = (Cost::Bytes(2_000), Cost::Bytes(4_000));
        assert_eq!(ignored(Some(two)).outgrown(Some(four)), Some((two, four)));
        assert_eq!(ignored(Some(two)).outgrown(Some(Cost::Bytes(3_999))), None);
        assert_eq!(ignored(None).outgrown(Some(four)), None);
        assert_eq!(ignored(Some(two)).outgrown(None), None);
    }
}
