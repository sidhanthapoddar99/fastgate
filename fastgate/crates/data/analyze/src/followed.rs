//! What a suggestion that fastgate follows over time can win, by the same rules as the findings.

use crate::findings::TargetCosts;
use fastgate_analytics::insights::{Most, Wins, track, wins};
use serde::Serialize;
use std::time::Duration;

/// Why nothing says what a suggestion can win.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NoTime {
    /// Nobody has to follow it any more.
    Closed,
    /// The kept runs do not say.
    Unknown,
}

impl TargetCosts<'_> {
    /// How much these runs can win at most by the suggestion with this key. `most` is the limit
    /// for one run when the newest analysis measured it.
    pub fn can_win(&self, key: &str, most: Option<Most>) -> Result<Duration, NoTime> {
        let key = track::parts(key).ok_or(NoTime::Unknown)?;
        match wins(key.code, key.subject).ok_or(NoTime::Unknown)? {
            Wins::EarlierEnd => self.at_the_end(key.kind, key.target),
            Wins::AtMost | Wins::Stopped => {
                let most = most.ok_or(NoTime::Unknown)?;
                self.at_the_end_by(key.kind, key.target, most)
            }
        }
        .ok_or(NoTime::Unknown)
    }
}
