//! Stop speculative recorders before their reclaim stalls accumulate in the admitted job.

use super::{OFlags, count, open_file, read, write};
use rustix::fd::OwnedFd;
use std::io;
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicU64, Ordering},
    mpsc,
};
use std::thread::{Builder, JoinHandle};
use std::time::{Duration, Instant};

const SAMPLE: Duration = Duration::from_millis(200);
const HOLD: Duration = Duration::from_secs(2);
const SOME_LIMIT: f64 = 10.0;
const FULL_LIMIT: f64 = 5.0;

pub struct PressureWatch {
    stop: mpsc::Sender<()>,
    worker: Option<JoinHandle<()>>,
}

impl PressureWatch {
    pub(super) fn start(
        group: Arc<OwnedFd>,
        fault: Arc<OnceLock<String>>,
        sampled_resident: Arc<AtomicU64>,
    ) -> io::Result<Self> {
        Pressure::read(&group)?;
        open_file(&group, "cgroup.kill", OFlags::WRONLY)?;
        let (stop, events) = mpsc::channel();
        let samples = resident_sampler(Arc::clone(&group), sampled_resident);
        let worker = Builder::new()
            .name("fastgate-recorder-pressure".into())
            .spawn(move || supervise(&group, &fault, &events, samples))?;
        Ok(Self {
            stop,
            worker: Some(worker),
        })
    }
}

impl Drop for PressureWatch {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn resident_sampler(group: Arc<OwnedFd>, peak: Arc<AtomicU64>) -> mpsc::SyncSender<()> {
    let (sample, requests) = mpsc::sync_channel(1);
    // Reading optional counters on another thread prevents a stalled memory.stat from
    // delaying the pressure stop or the original verdict.
    let _ = Builder::new()
        .name("fastgate-recorder-memory-sample".into())
        .spawn(move || {
            while requests.recv().is_ok() {
                if let Some(bytes) = read(&group, "memory.stat")
                    .ok()
                    .as_deref()
                    .and_then(resident)
                {
                    peak.fetch_max(bytes, Ordering::Relaxed);
                }
            }
        });
    sample
}

fn resident(stat: &str) -> Option<u64> {
    count(stat, "anon")
        .ok()?
        .checked_add(count(stat, "file_mapped").ok()?)
}

fn supervise(
    group: &OwnedFd,
    fault: &OnceLock<String>,
    stop: &mpsc::Receiver<()>,
    samples: mpsc::SyncSender<()>,
) {
    let mut window = Window::default();
    while stop.recv_timeout(SAMPLE) == Err(mpsc::RecvTimeoutError::Timeout) {
        let _ = samples.try_send(());
        if fault.get().is_none() {
            match observe(group, &mut window) {
                Ok(None) => continue,
                Ok(Some(pressure)) => {
                    let _ = fault.set(format!(
                        "Rust recorder memory pressure stayed above {SOME_LIMIT:.0}% some or \
                         {FULL_LIMIT:.0}% full for {}s (some avg10 {:.2}%, full avg10 {:.2}%)",
                        HOLD.as_secs(),
                        pressure.some,
                        pressure.full,
                    ));
                }
                Err(why) => {
                    let _ = fault.set(format!(
                        "Rust recorder memory pressure could not be read: {why}"
                    ));
                }
            }
        }
        // A startup helper may have crossed its parent-side check just before fault was set.
        // Until the scheduler retires, also stop any such helper that reaches this cgroup late.
        if !matches!(populated(group), Ok(false)) {
            let _ = write(group, "cgroup.kill", "1");
        }
    }
}

fn observe(group: &OwnedFd, window: &mut Window) -> io::Result<Option<Pressure>> {
    let pressure = Pressure::read(group)?;
    let busy = pressure.above() && populated(group)?;
    Ok(window.observe(Instant::now(), busy).then_some(pressure))
}

fn populated(group: &OwnedFd) -> io::Result<bool> {
    let mut events = open_file(group, "cgroup.events", OFlags::RDONLY)?;
    super::super::flag(&mut events, b"populated ")
}

#[derive(Default)]
struct Window(Option<Instant>);

impl Window {
    fn observe(&mut self, now: Instant, above: bool) -> bool {
        if above {
            now.saturating_duration_since(*self.0.get_or_insert(now)) >= HOLD
        } else {
            self.0 = None;
            false
        }
    }
}

struct Pressure {
    some: f64,
    full: f64,
}

impl Pressure {
    fn read(group: &OwnedFd) -> io::Result<Self> {
        Self::parse(&read(group, "memory.pressure")?)
            .ok_or_else(|| io::Error::other("memory.pressure has no unique some and full averages"))
    }

    fn parse(text: &str) -> Option<Self> {
        Some(Self {
            some: average(text, "some")?,
            full: average(text, "full")?,
        })
    }

    fn above(&self) -> bool {
        self.some > SOME_LIMIT || self.full > FULL_LIMIT
    }
}

fn average(text: &str, kind: &str) -> Option<f64> {
    let mut rows = text
        .lines()
        .filter_map(|row| row.strip_prefix(kind)?.strip_prefix(' '));
    let mut averages = rows
        .next()?
        .split_ascii_whitespace()
        .filter_map(|field| field.strip_prefix("avg10="));
    let sample: f64 = averages.next()?.parse().ok()?;
    ((0.0..=100.0).contains(&sample) && rows.next().is_none() && averages.next().is_none())
        .then_some(sample)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resident_samples_require_both_unique_fields_and_exclude_unmapped_cache() {
        assert_eq!(resident("anon 10\nfile 1000\nfile_mapped 20\n"), Some(30));
        assert_eq!(resident("anon 10\nfile 1000\n"), None);
        assert_eq!(resident("anon 10\nanon 1\nfile_mapped 20\n"), None);
    }

    #[test]
    fn either_local_average_can_exceed_its_limit() {
        for (some, full, above) in [(10.0, 5.0, false), (10.1, 1.0, true), (9.0, 5.1, true)] {
            let text =
                format!("some avg10={some} avg60=4.12 total=113\nfull avg10={full} total=110\n");
            assert_eq!(Pressure::parse(&text).unwrap().above(), above);
        }
        assert!(Pressure::parse("some avg10=1.0\nfull avg10=NaN\n").is_none());
        assert!(Pressure::parse("some avg10=0\nfull avg10=2 avg10=3\n").is_none());
    }

    #[test]
    fn pressure_must_be_continuous_for_the_entire_window() {
        let start = Instant::now();
        let mut window = Window::default();
        assert!(!window.observe(start, true));
        assert!(!window.observe(start + HOLD - SAMPLE, true));
        assert!(!window.observe(start + HOLD, false));
        assert!(!window.observe(start + HOLD + SAMPLE, true));
        assert!(window.observe(start + HOLD * 2 + SAMPLE, true));
    }
}
