//! Measure consecutive memory pressure in the owned slice. A short spike does not end the run.
//!
//! The kernel counts the pressure of every cgroup below the slice too. A program that stalls at a
//! small limit of its own, such as a database in a scope, is no reason to end a run that has room.

use crate::launch::{STALLED_AT_LIMIT, Watch};
use crate::machine::cgroup;
use fastgate_schedule::model::stalls;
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
    /// Whether the run met its own limit while it lasted, when that could be read. Pressure in a
    /// run that did not comes from elsewhere: a machine that ran short, or a cgroup inside the run.
    own: Option<bool>,
}

impl SlicePressure {
    pub(super) fn sample(
        &mut self,
        dir: &Path,
        machine: Option<&Watch>,
    ) -> Result<Option<String>, String> {
        let full = cgroup::memory_pressure(dir).map_err(|d| d.cause)?;
        let lasted = self.observe(Instant::now(), full, || cgroup::own_limit_met(dir));
        let Some(Lasted { full, own }) = lasted else {
            return Ok(None);
        };
        if own == Some(false) && has_room(machine, full)? {
            return Ok(None);
        }
        let whose = if own == Some(true) {
            STALLED_AT_LIMIT
        } else {
            "run"
        };
        Ok(Some(format!(
            "{whose} memory pressure stayed above {LIMIT:.0}% for {}s (full avg10 {full:.2}%)",
            HOLD.as_secs()
        )))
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
            own: before.zip(met()).map(|(before, met)| met > before),
        })
    }
}

/// Whether the machine has memory to spare, by the rule that lets new work start. Without a look
/// at the machine nobody knows, and the run ends.
fn has_room(machine: Option<&Watch>, full: f64) -> Result<bool, String> {
    let Some(watch) = machine else {
        return Ok(false);
    };
    let (available, total) = watch.memory()?;
    Ok(available >= watch.floor && stalls(total, available, Some(full)).is_none())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NEVER: fn() -> Option<u64> = || Some(0);

    fn lasted(full: f64) -> Option<Lasted> {
        Some(Lasted {
            full,
            own: Some(false),
        })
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

    /// A cgroup folder and a memory file that a test writes.
    struct Fake(tempfile::TempDir);

    impl Fake {
        fn new() -> Self {
            let fake = Self(tempfile::tempdir().expect("a cgroup folder"));
            fake.write(
                "memory.pressure",
                "some avg10=90.00 avg60=0.00 avg300=0.00 total=9\n\
                 full avg10=73.25 avg60=0.00 avg300=0.00 total=9\n",
            );
            fake
        }

        fn write(&self, name: &str, text: &str) {
            std::fs::write(self.0.path().join(name), text).expect("a file of the cgroup");
        }

        fn events(&self, (high, max): (u32, u32)) {
            let text = format!("low 0\nhigh {high}\nmax {max}\noom 0\noom_kill 0\n");
            self.write("memory.events.local", &text);
        }

        /// A machine with 8 GiB, of which this much is available.
        fn machine(&self, available_gib: u64) -> Watch {
            let of = |gib: u64| gib << 20;
            let text = format!(
                "MemTotal: {} kB\nMemAvailable: {} kB\n",
                of(8),
                of(available_gib)
            );
            self.write("meminfo", &text);
            Watch {
                floor: 0,
                meminfo: self.0.path().join("meminfo"),
            }
        }

        /// What the watch says once the pressure lasted, with the limit met this often by then.
        fn after_the_hold(&self, then: (u32, u32), machine: Option<&Watch>) -> Option<String> {
            let since = Instant::now();
            self.events((7, 3));
            let mut watch = SlicePressure::Clear;
            assert_eq!(watch.sample(self.0.path(), machine), Ok(None));
            let SlicePressure::Above { since: began, .. } = &mut watch else {
                panic!("the pressure is above the line");
            };
            *began = since.checked_sub(HOLD).expect("a machine up that long");
            self.events(then);
            watch.sample(self.0.path(), machine).expect("a reading")
        }
    }

    /// A machine that ran short stalls a run as well, and that run needs no more than it had. A
    /// limit that the run met before the pressure began says nothing of it.
    #[test]
    fn only_a_limit_met_while_the_pressure_lasts_is_the_runs_own() {
        let fake = Fake::new();
        let short = fake.machine(1);
        for (then, own) in [((7, 3), false), ((8, 3), true), ((7, 4), true)] {
            let why = fake.after_the_hold(then, Some(&short)).expect("a stop");
            assert_eq!(why.starts_with(STALLED_AT_LIMIT), own, "{then:?}: {why}");
            assert!(why.contains("73.25%"), "{why}");
        }
    }

    #[test]
    fn a_program_at_a_limit_of_its_own_inside_the_run_does_not_end_the_run() {
        let fake = Fake::new();
        let free = fake.machine(6);
        assert_eq!(fake.after_the_hold((7, 3), Some(&free)), None);
        let why = fake.after_the_hold((8, 3), Some(&free)).expect("its own");
        assert!(why.starts_with(STALLED_AT_LIMIT), "{why}");
        let why = fake.after_the_hold((7, 3), None);
        assert!(why.is_some(), "nobody knows whether the machine has room");
        let low = Watch {
            floor: 7 << 30,
            ..free
        };
        let why = fake.after_the_hold((7, 3), Some(&low));
        assert!(why.is_some(), "less is free than must stay free");
    }

    /// A doubt ends the run, as before.
    #[test]
    fn a_limit_that_cannot_be_read_ends_the_run() {
        let fake = Fake::new();
        let free = fake.machine(6);
        let began = Instant::now();
        let mut watch = SlicePressure::Clear;
        assert_eq!(watch.sample(fake.0.path(), Some(&free)), Ok(None));
        let SlicePressure::Above { since, .. } = &mut watch else {
            panic!("the pressure is above the line");
        };
        *since = began.checked_sub(HOLD).expect("a machine up that long");
        let why = watch.sample(fake.0.path(), Some(&free));
        assert!(matches!(why, Ok(Some(why)) if why.starts_with("run ")));
    }
}
