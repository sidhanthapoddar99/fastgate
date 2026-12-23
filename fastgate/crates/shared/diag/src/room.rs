//! How long the starts of a target or of a check waited until the machine had room for them.

use serde::{Deserialize, Serialize};

/// What such a start waits for, in the words of every line that tells it.
pub const ROOM: &str = "room to start a command";

/// One wait that was long enough to tell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Room {
    pub waited_ms: u64,
    /// What the machine lacked at the last look, with its numbers.
    pub why: String,
}

impl Room {
    /// This wait and `other`, which came before or after it.
    #[must_use]
    pub fn and(self, other: Self) -> Self {
        let waited_ms = self.waited_ms + other.waited_ms;
        let longer = std::cmp::max_by_key(self, other, |room| room.waited_ms);
        Self {
            waited_ms,
            ..longer
        }
    }
}
