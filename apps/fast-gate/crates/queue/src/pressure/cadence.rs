use serde::{Deserialize, Serialize};

pub(super) const OVERVIEW_MS: u64 = 10_000;
const CENSUS_MS: u64 = 30_000;
const ARCHIVE_MS: u64 = 600_000;
const GRANTS_MS: u64 = 1_000;
const PRESSURE_BAND: u64 = 2 << 30;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Cadence {
    overview: Option<u64>,
    census: Option<u64>,
    archive: Option<u64>,
}

pub(super) struct Due {
    pub overview: bool,
    pub census: bool,
    pub archive: bool,
    pub episode: bool,
}

impl Due {
    pub fn record_sample(&self) -> bool {
        self.overview || self.census || self.archive || self.episode
    }
}

impl Cadence {
    pub(super) fn tick(&mut self, now: u64, nearby: bool, warning: bool) -> Due {
        Due {
            overview: due(&mut self.overview, now, OVERVIEW_MS),
            census: due(&mut self.census, now, CENSUS_MS),
            archive: due(&mut self.archive, now, ARCHIVE_MS),
            episode: nearby || warning,
        }
    }
}

pub(super) fn near_recording_band(available: u64, reserve: u64) -> bool {
    available <= reserve.saturating_add(PRESSURE_BAND)
}

pub(super) fn grants_due(prior: Option<u64>, now: u64) -> bool {
    prior.is_none_or(|prior| now.saturating_sub(prior) >= GRANTS_MS)
}

fn due(previous: &mut Option<u64>, now: u64, period: u64) -> bool {
    if previous.is_some_and(|prior| now.saturating_sub(prior) < period) {
        return false;
    }
    *previous = Some(now);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn four_ticks_a_second_keep_one_day_of_coarse_samples_and_rare_writes() {
        let mut clock = Cadence::default();
        let (mut overview, mut census, mut archive) = (0, 0, 0);
        for tick in (0..86_400_000).step_by(250) {
            let due = clock.tick(tick, false, false);
            overview += usize::from(due.overview);
            census += usize::from(due.census);
            archive += usize::from(due.archive);
            assert!(!due.episode);
        }
        assert_eq!((overview, census, archive), (8_640, 2_880, 144));
    }

    #[test]
    fn dense_episode_samples_do_not_accelerate_census_or_archive() {
        let mut clock = Cadence::default();
        let first = clock.tick(0, true, false);
        assert!(first.overview && first.census && first.archive && first.episode);
        let saved = serde_json::to_vec(&clock).unwrap();
        let mut successor: Cadence = serde_json::from_slice(&saved).unwrap();
        let due = successor.tick(250, false, true);
        assert!(due.episode);
        assert!(!due.overview && !due.census && !due.archive);
        let relief = successor.tick(10_000, false, false);
        assert!(relief.overview);
        assert!(!relief.episode);
    }
}
