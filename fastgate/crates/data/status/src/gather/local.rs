//! The local clock over the kept days, asked again now and then, because a person can change it.

use crate::doc::{LocalTime, Part, UtcOffset};
use fastgate_analytics::commands::KEEP_DAYS;
use std::time::{Duration, Instant};

const EVERY: Duration = Duration::from_secs(10);
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// Days with commands are kept, so the oldest can lie further back than their number. A clock
/// that was wrong once must not make every question walk decades.
const LONGEST_MS: i64 = 3 * 366 * DAY_MS;

#[derive(Default)]
pub(super) struct Reader(Option<(Instant, Part<LocalTime>)>);

impl Reader {
    /// The offsets from the oldest kept command, or from as many days as are kept, to tomorrow.
    pub(super) fn get(
        &mut self,
        oldest_ms: Option<i64>,
        now: Instant,
        at_ms: u64,
    ) -> Part<LocalTime> {
        if let Some((at, part)) = &self.0
            && now.saturating_duration_since(*at) < EVERY
        {
            return part.clone();
        }
        let at_ms = i64::try_from(at_ms).unwrap_or(i64::MAX - DAY_MS);
        let kept = at_ms - i64::from(KEEP_DAYS) * DAY_MS;
        let from = oldest_ms
            .map_or(kept, |oldest| kept.min(oldest - DAY_MS))
            .max(at_ms - LONGEST_MS);
        let part = match fastgate_analytics::local_time::offsets(from, at_ms + DAY_MS) {
            Ok(offsets) => Part::Read(LocalTime {
                offsets: offsets
                    .into_iter()
                    .map(|o| UtcOffset {
                        from_ms: o.from_ms,
                        minutes: o.minutes,
                    })
                    .collect(),
            }),
            Err(d) => Part::Unknown {
                why: d.cause.clone(),
            },
        };
        self.0 = Some((now, part.clone()));
        part
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_offsets_reach_the_oldest_kept_command() {
        let at_ms = 1_797_066_127_000;
        let oldest = at_ms - 400 * DAY_MS;
        let part = Reader::default().get(Some(oldest), Instant::now(), at_ms as u64);
        let first = part.read().unwrap().offsets[0];
        assert!(first.from_ms <= oldest, "{first:?}");
    }
}
