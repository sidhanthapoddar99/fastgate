//! Measure consecutive memory pressure in the owned slice. A short spike does not end the run.

use std::path::Path;
use std::time::{Duration, Instant};

const LIMIT: f64 = 40.0;
const HOLD: Duration = Duration::from_secs(20);

pub(super) enum SlicePressure {
    Clear,
    Above(Instant),
}

impl SlicePressure {
    pub(super) fn sample(&mut self, dir: &Path) -> Result<Option<String>, String> {
        let full =
            crate::machine::pressure(&dir.join("memory.pressure"), "full").map_err(|d| d.cause)?;
        Ok(self.observe(Instant::now(), full).map(|value| {
            format!(
                "run memory pressure stayed above {LIMIT:.0}% for {}s (full avg10 {value:.2}%)",
                HOLD.as_secs()
            )
        }))
    }

    fn observe(&mut self, now: Instant, full: Option<f64>) -> Option<f64> {
        let above = full.filter(|value| *value > LIMIT);
        let (next, retire) = match (&*self, above) {
            (_, None) => (Self::Clear, None),
            (Self::Clear, Some(_)) => (Self::Above(now), None),
            (Self::Above(since), Some(value)) => (
                Self::Above(*since),
                (now.saturating_duration_since(*since) >= HOLD).then_some(value),
            ),
        };
        *self = next;
        retire
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sustained_pressure_retires_after_the_full_interval() {
        let began = Instant::now();
        let mut watch = SlicePressure::Clear;
        assert_eq!(watch.observe(began, Some(41.0)), None);
        assert_eq!(
            watch.observe(began + HOLD - Duration::from_millis(1), Some(41.0)),
            None
        );
        assert_eq!(watch.observe(began + HOLD, Some(42.0)), Some(42.0));
    }

    #[test]
    fn relief_or_an_unavailable_sample_restarts_the_interval() {
        let began = Instant::now();
        for relief in [None, Some(LIMIT)] {
            let mut watch = SlicePressure::Clear;
            assert_eq!(watch.observe(began, Some(41.0)), None);
            assert_eq!(watch.observe(began + HOLD / 2, relief), None);
            assert_eq!(watch.observe(began + HOLD, Some(41.0)), None);
            assert_eq!(watch.observe(began + HOLD * 2, Some(41.0)), Some(41.0));
        }
    }
}
