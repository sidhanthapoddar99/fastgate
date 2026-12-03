//! Why a look-up or a cut gives no pass. Every reason is a miss: the unit runs, and a refusal
//! always wins over a pass.

use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Miss {
    /// No segment holds a pass under the key.
    Absent,
    /// No readable pass is under the key, and a segment or a record on the way failed its checks.
    Damaged(String),
    /// Every pass under the key finished longer ago than the store keeps passes.
    Expired,
    /// The key is refused: a run of it failed.
    Refused,
    /// The recipe is quarantined.
    Quarantined,
    /// The recipe's attempt marks are incomplete or malformed, so its outcome is unknown.
    Unresolved,
    /// An attempt of the recipe began or ended between the two cuts.
    Moved,
    /// The cuts did not read this recipe's or this key's marks.
    Unread,
    /// The store was reset past the generation this handle opened.
    Reset,
}

impl fmt::Display for Miss {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Miss::Absent => f.write_str("no pass is stored for this key"),
            Miss::Damaged(why) => write!(f, "no readable pass is stored for this key: {why}"),
            Miss::Expired => f.write_str("the stored pass is older than the store keeps passes"),
            Miss::Refused => f.write_str("a run with this key failed, so its key is refused"),
            Miss::Quarantined => f.write_str("this recipe is quarantined"),
            Miss::Unresolved => {
                f.write_str("this recipe has incomplete or malformed attempt marks")
            }
            Miss::Moved => f.write_str("an attempt of this recipe began or ended meanwhile"),
            Miss::Unread => f.write_str("the marks of this unit were not read"),
            Miss::Reset => f.write_str("the store was reset"),
        }
    }
}
