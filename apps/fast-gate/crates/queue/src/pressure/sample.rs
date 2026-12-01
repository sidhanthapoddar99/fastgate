use super::trend::{Reading, Signal, Trend};
use super::{Sample, census, files};
use crate::bounded_io::{self, MonotonicDeadline};
use crate::machine::{MEMINFO, MEMORY_PSI, parse};
use crate::model::{boot_ms, now_ms};
use crate::store::Store;
use std::path::Path;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Sampler {
    trend: Trend,
}

impl Sampler {
    pub(super) fn sample(&mut self, store: &Store, boot: &str, history: &Path, signal: &Path) {
        let tick = boot_ms();
        let at_ms = now_ms();
        let reading = read_host(tick);
        let (stall, phase) = self.trend.sample(reading);
        let row = Signal {
            boot: boot.to_owned(),
            tick_ms: tick,
            available: reading.available,
            phase,
        };
        if let Ok(encoded) = serde_json::to_vec(&row) {
            let _ = files::replace(signal, &encoded);
        }

        let cutoff = MonotonicDeadline::after(Duration::from_millis(100))
            .expect("the recorder's grant read window fits");
        let measured = bounded_io::within_cutoff(Some(cutoff), || store.pressure_grants());
        let (grants, grants_complete) = measured.unwrap_or_default();
        // A grant without a verified slice may share a nominally outside cgroup.
        let outside_attributable =
            grants_complete && grants.iter().all(|g| g.memory_current.is_some());
        let (outside, outside_complete) = if outside_attributable {
            census::read(Instant::now() + Duration::from_millis(100))
        } else {
            (Vec::new(), false)
        };
        let _ = files::append(
            history,
            &Sample {
                boot: row.boot,
                at_ms,
                tick_ms: tick,
                memory_available: row.available,
                stall,
                trend: phase,
                grants,
                grants_complete,
                outside,
                outside_complete,
            },
        );
    }
}

fn read_host(tick_ms: u64) -> Reading {
    let deadline = MonotonicDeadline::after(Duration::from_millis(25))
        .expect("the recorder's host read window fits");
    bounded_io::within_cutoff(Some(deadline), || Reading {
        tick_ms,
        available: bounded_io::text(Path::new(MEMINFO))
            .ok()
            .and_then(|text| parse::meminfo(&text, "MemAvailable")),
        totals: bounded_io::text(Path::new(MEMORY_PSI))
            .ok()
            .and_then(|text| {
                Some((
                    parse::pressure_total(&text, "some")?,
                    parse::pressure_total(&text, "full")?,
                ))
            }),
    })
}
