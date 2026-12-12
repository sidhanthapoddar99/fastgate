//! Advisory activity from the native recorder below this exact admitted slice.

use super::Ended;
use crate::machine::units::Pin;
use fastgate_base::bounded_io;
use fastgate_base::deadline::MonotonicDeadline;
use std::time::{Duration, Instant};

const SAMPLE_INTERVAL: Duration = Duration::from_millis(250);
const SAMPLE_WINDOW: Duration = Duration::from_millis(10);
const RECENT: Duration = Duration::from_secs(1);
const NOTE: &str =
    "An optional Rust recorder was active shortly before retirement and may have contributed.";

#[derive(Clone, Copy, Default)]
pub(super) struct Activity {
    last_probe: Option<Instant>,
    last_active: Option<Instant>,
    observed_exit: Option<Instant>,
}

impl Activity {
    pub(super) fn sample(&mut self, pin: &Pin, unit: &str) {
        let now = Instant::now();
        if self
            .last_probe
            .is_some_and(|last| now.duration_since(last) < SAMPLE_INTERVAL)
        {
            return;
        }
        self.last_probe = Some(now);
        if bounded_io::remaining(SAMPLE_WINDOW) < SAMPLE_WINDOW {
            return;
        }
        let Some(until) = MonotonicDeadline::after(SAMPLE_WINDOW) else {
            return;
        };
        let Ok(pin) = pin.try_clone() else { return };
        let unit = unit.to_owned();
        if bounded_io::pressure_before(until, move || {
            Ok(crate::machine::units::recorder::active_below(&pin, &unit))
        })
        .unwrap_or(false)
        {
            self.last_active = Some(now);
        }
    }

    pub(super) fn observe_exit(&mut self) {
        self.observed_exit = Some(Instant::now());
    }

    pub(super) fn annotate(&self, ended: &mut Ended) {
        let Ended::Retired(why) = ended else { return };
        if self
            .last_active
            .zip(self.observed_exit)
            .is_some_and(|(active, observed_exit)| {
                observed_exit
                    .checked_duration_since(active)
                    .is_some_and(|age| age <= RECENT)
            })
            && memory_retirement(why)
        {
            why.push_str(if why.ends_with('.') { " " } else { ". " });
            why.push_str(NOTE);
        }
    }
}

fn memory_retirement(why: &str) -> bool {
    why.starts_with("available memory fell to ")
        || why.starts_with("run memory pressure stayed above ")
        || why.starts_with("systemd recorded an OOM kill in ")
        || why.starts_with("an allocation hit the run's hard memory cap ")
        || why.starts_with("the run hit its hard memory cap ")
        || (why.starts_with("the kernel recorded ") && why.contains(" OOM kill(s) in the run;"))
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
