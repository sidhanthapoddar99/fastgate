//! Measure consecutive memory pressure in the owned slice. A short spike does not end the run.

use crate::launch::STALLED_AT_LIMIT;
use crate::machine::cgroup;
use std::path::Path;
use std::time::{Duration, Instant};

const LIMIT: f64 = 40.0;
const HOLD: Duration = Duration::from_secs(20);

pub(super) enum SlicePressure {
    Clear,
    Above {
        since: Instant,
        /// How often the run had met its own memory limit by then, when that could be read.
        met: Option<u64>,
    },
}

/// Pressure that lasted long enough to end the run.
#[derive(Debug, PartialEq)]
struct Lasted {
    full: f64,
    /// The run met its own limit while it lasted. Pressure in a run that did not comes from
    /// elsewhere, such as a machine that ran short.
    own: bool,
}

impl SlicePressure {
    pub(super) fn sample(&mut self, dir: &Path) -> Result<Option<String>, String> {
        let full = cgroup::memory_pressure(dir).map_err(|d| d.cause)?;
        let lasted = self.observe(Instant::now(), full, || cgroup::own_limit_met(dir));
        Ok(lasted.map(|Lasted { full, own }| {
            let whose = if own { STALLED_AT_LIMIT } else { "run" };
            format!(
                "{whose} memory pressure stayed above {LIMIT:.0}% for {}s (full avg10 {full:.2}%)",
                HOLD.as_secs()
            )
        }))
    }

    /// `met` counts how often the run met its own limit until now.
    fn observe(
        &mut self,
        now: Instant,
        full: Option<f64>,
        met: impl FnOnce() -> Option<u64>,
    ) -> Option<Lasted> {
        let Some(full) = full.filter(|value| *value > LIMIT) else {
            *self = Self::Clear;
            return None;
        };
        let Self::Above { since, met: before } = *self else {
            *self = Self::Above {
                since: now,
                met: met(),
            };
            return None;
        };
        (now.saturating_duration_since(since) >= HOLD).then(|| Lasted {
            full,
            own: before.zip(met()).is_some_and(|(before, met)| met > before),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NEVER: fn() -> Option<u64> = || Some(0);

    fn lasted(full: f64) -> Option<Lasted> {
        Some(Lasted { full, own: false })
    }

    #[test]
    fn sustained_pressure_retires_after_the_full_interval() {
        let began = Instant::now();
        let mut watch = SlicePressure::Clear;
        assert_eq!(watch.observe(began, Some(41.0), NEVER), None);
        let early = began + HOLD - Duration::from_millis(1);
        assert_eq!(watch.observe(early, Some(41.0), NEVER), None);
        assert_eq!(watch.observe(began + HOLD, Some(42.0), NEVER), lasted(42.0));
    }

    #[test]
    fn relief_or_an_unavailable_sample_restarts_the_interval() {
        let began = Instant::now();
        for relief in [None, Some(LIMIT)] {
            let mut watch = SlicePressure::Clear;
            assert_eq!(watch.observe(began, Some(41.0), NEVER), None);
            assert_eq!(watch.observe(began + HOLD / 2, relief, NEVER), None);
            assert_eq!(watch.observe(began + HOLD, Some(41.0), NEVER), None);
            assert_eq!(
                watch.observe(began + HOLD * 2, Some(41.0), NEVER),
                lasted(41.0)
            );
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod cgroup_tests {
    use super::*;

    /// A machine that ran short stalls a run as well, and that run needs no more than it had. A
    /// limit that the run met before the pressure began says nothing of it.
    #[test]
    fn only_a_limit_met_while_the_pressure_lasts_is_the_runs_own() {
        let dir = tempfile::tempdir().expect("a cgroup folder");
        let write = |name: &str, text: &str| {
            std::fs::write(dir.path().join(name), text).expect("a file of the cgroup");
        };
        let events = |high: u32, max: u32| {
            write(
                "memory.events.local",
                &format!("low 0\nhigh {high}\nmax {max}\noom 0\noom_kill 0\n"),
            );
        };
        write(
            "memory.pressure",
            "some avg10=90.00 avg60=0.00 avg300=0.00 total=9\n\
             full avg10=73.25 avg60=0.00 avg300=0.00 total=9\n",
        );
        for (then, own) in [((7, 3), false), ((8, 3), true), ((7, 4), true)] {
            let since = Instant::now();
            events(7, 3);
            let mut watch = SlicePressure::Clear;
            assert_eq!(watch.sample(dir.path()), Ok(None));
            let SlicePressure::Above { since: began, .. } = &mut watch else {
                panic!("the pressure is above the line");
            };
            *began = since.checked_sub(HOLD).expect("a machine up that long");
            events(then.0, then.1);
            let why = watch.sample(dir.path()).unwrap().expect("a stop");
            assert_eq!(why.starts_with(STALLED_AT_LIMIT), own, "{then:?}: {why}");
            assert!(why.contains("73.25%"), "{why}");
        }
    }
}
