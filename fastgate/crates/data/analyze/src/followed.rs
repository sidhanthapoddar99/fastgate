//! What a suggestion that fastgate follows over time can win, by the same rules as the findings.

use crate::findings::TargetCosts;
use fastgate_analytics::insights::{Wins, track, wins};
use serde::Serialize;
use std::time::Duration;

/// Why nothing says what a suggestion can win.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NoTime {
    /// Nobody has to follow it any more.
    Closed,
    /// Its target got slower before the runs that were read, which so do not know the old time.
    Older,
    /// The kept runs do not say.
    Unknown,
}

impl TargetCosts<'_> {
    /// How much the runs, which are those from `since_ms` on, can win at most by the suggestion with
    /// this key, which was first made at `first_ms`. `split`: what it wins of one run at most when it
    /// is about one long test, as the newest analysis measured that.
    pub fn can_win(
        &self,
        (key, first_ms): (&str, i64),
        since_ms: i64,
        split: Option<Duration>,
    ) -> Result<Duration, NoTime> {
        let key = track::parts(key).ok_or(NoTime::Unknown)?;
        match wins(key.code, key.subject).ok_or(NoTime::Unknown)? {
            Wins::EarlierEnd => self.at_the_end(key.kind, key.target),
            Wins::SplitTest => {
                let most = split.ok_or(NoTime::Unknown)?;
                self.at_the_end_by(key.kind, key.target, most)
            }
            Wins::OldTime if first_ms < since_ms => return Err(NoTime::Older),
            Wins::OldTime => self.got_slower(key.kind, key.target, first_ms),
        }
        .ok_or(NoTime::Unknown)
    }
}
