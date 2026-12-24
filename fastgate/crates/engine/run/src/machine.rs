//! The run's share of the machine, and how loaded the machine was while it ran.
//!
//! A run asks [`Machine::reserve`] for its share before any prepare step, and holds the [`Share`]
//! until every target's process tree has retired, not only until its top process exits. The
//! CLI supplies a machine-queue implementation of [`Machine`].

use fastgate_exec::capabilities::{PeakKind, Probed};
use fastgate_exec::isolation::host;
use fastgate_exec::process::room::Told;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The point where a run asks for its share of the machine.
pub trait Machine {
    fn reserve(&self) -> fastgate_diag::Result<Box<dyn Share + '_>>;
}

/// Checks whether the queue can still start work for a held share.
pub type WorkCheck = Arc<
    dyn Fn(
            fastgate_exec::process::owned::WorkPhase,
            Option<std::time::Instant>,
            &mut dyn FnMut() -> fastgate_diag::Result<()>,
        ) -> fastgate_diag::Result<()>
        + Send
        + Sync,
>;

/// Hears of the starts that wait for room.
pub type Tell = Box<dyn Fn(Told<'_>) + Send + Sync>;

/// A held share. The run drops it only after its process trees retire.
pub trait Share {
    /// Unix milliseconds when this run received its own grant, or when it began in the older grant
    /// of its gate. `None` when nobody knows it.
    fn granted_at_ms(&self) -> Option<u64> {
        None
    }
    /// How many test processes the run may start at once.
    fn width(&self) -> u32;
    /// The memory that everything the run starts shares. `None` where no lease says it.
    fn allowance(&self) -> Option<Allowance> {
        None
    }
    /// Runtime bindings supplied by the verified lease.
    fn lease_env(&self) -> &[(String, String)] {
        &[]
    }
    /// The memory check to make before each producer or prepare command is started. `_tell` hears of
    /// the waits of those that this check starts.
    fn work_check(&self, _tell: Tell) -> Option<WorkCheck> {
        None
    }
    /// The unit the queue owns around the runner and all of its producer units, which also holds
    /// the kill evidence of the units made below it.
    fn unit(&self) -> Option<&fastgate_exec::isolation::Unit> {
        None
    }
    /// The private folder where the run's logs are written first, so they count toward the
    /// grant's runner scratch limit, or `None` when the grant has no temporary claim. Every
    /// share answers, because a log staged outside the claim escapes that limit.
    fn staging_logs(&self) -> std::io::Result<Option<std::path::PathBuf>>;
}

/// The memory that a run's builds and test processes share, and what one process of it is charged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Allowance {
    pub memory: u64,
    /// The most a test process is charged, whatever its language's size for one. A gate has none:
    /// it runs no more processes than its memory holds at their full size. A plain run charges a
    /// process at most its thread's part of the memory, so its memory never leaves a thread idle
    /// while nothing builds, and its hard limit holds processes that grow past that.
    pub most: Option<u64>,
}

impl Allowance {
    /// What a process that may take `each` bytes is charged.
    pub fn charge(&self, each: u64) -> u64 {
        self.most.map_or(each, |most| each.min(most))
    }

    /// The same after the run got `more` bytes for `width` threads in all. A process that counted
    /// for no more than its thread's part still does.
    pub fn raised(self, more: u64, width: u32) -> Self {
        let memory = self.memory.saturating_add(more);
        let part = memory / u64::from(width.max(1));
        let most = self.most.map(|_| part);
        Self { memory, most }
    }

    /// How many processes of `each` bytes run at once on `width` threads.
    pub fn width(&self, width: u32, each: u64) -> u32 {
        let fit = self.memory / self.charge(each).max(1);
        width.min(u32::try_from(fit).unwrap_or(u32::MAX))
    }
}

/// The machine counts as over-full when the one-minute load average per CPU passes this, because
/// then runnable work waits for a CPU and a case's own time grows with the load, not the test.
pub const OVER_FULL_LOAD: f64 = 1.5;

/// ... or when the available memory falls below this share of the total, because the kernel then
/// reclaims and swaps and every process slows.
pub const OVER_FULL_MEMORY: f64 = 0.05;

/// ... or when some task waited for a CPU for this share of the last 10 s, from
/// `/proc/pressure/cpu`. The load average lags by tens of seconds; pressure shows a burst that
/// starts and ends inside one short target.
pub const OVER_FULL_CPU_PRESSURE: f64 = 50.0;

/// ... or when every task stalled on memory for this share of the last 10 s, the queue's own
/// pressure stop.
pub const OVER_FULL_MEMORY_PRESSURE: f64 = 10.0;

/// Samples the machine's load once a second while a run lasts, for the whole run and for the
/// window of the target that runs now, so one busy moment never judges another target's cases.
pub struct LoadWatch {
    stop: Arc<AtomicBool>,
    seen: Arc<Mutex<Records>>,
    handle: Option<std::thread::JoinHandle<()>>,
}

/// What the watch saw.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Seen {
    /// The highest one-minute load average per CPU.
    pub load_max: Option<f64>,
    pub over_full: bool,
    /// Some sample could not be read, so the machine may have been over-full unseen.
    pub unread: bool,
}

impl Seen {
    pub fn pressure(self) -> Result<bool, &'static str> {
        if self.unread {
            Err("the target's machine pressure could not be read for its whole window")
        } else {
            Ok(self.over_full)
        }
    }

    /// Whether the machine was over-full, as the host reports it: `Known(None)` where the host
    /// keeps none of the readings the watch samples, and `Unread` when some sample was missed.
    pub fn over_full_probed(self) -> Probed<Option<bool>> {
        self.over_full_on(kept_here())
    }

    fn over_full_on(self, kept: bool) -> Probed<Option<bool>> {
        if !kept {
            return Probed::Known(None);
        }
        match self.pressure() {
            Ok(over_full) => Probed::Known(Some(over_full)),
            Err(why) => Probed::Unread(why.into()),
        }
    }
}

/// Whether this host keeps what the watch samples: the kernel's load average, memory and pressure
/// files under `/proc`. Only the kernel whose cgroups charge a tree's memory pages keeps them, and
/// the host's peak kind names that kernel without a probe.
fn kept_here() -> bool {
    host::peak_kind() == PeakKind::ChargedPages
}

/// The watch's two records. Sampling and resetting them share one lock, so the final
/// snapshot includes every sample that began in the target's window.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Records {
    run: Seen,
    window: Option<Seen>,
    pressure_files: PressureFiles,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct PressureFiles {
    cpu: bool,
    memory: bool,
}

impl LoadWatch {
    pub fn start() -> Result<Self, String> {
        Self::start_with(|watch| {
            std::thread::Builder::new()
                .name("fastgate pressure".into())
                .spawn(watch)
        })
    }

    pub(crate) fn start_with(
        spawn: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<std::thread::JoinHandle<()>>,
    ) -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let seen = Arc::new(Mutex::new(Records::default()));
        let (s, w) = (Arc::clone(&stop), Arc::clone(&seen));
        let handle = spawn(Box::new(move || {
            // One sample a second. Stopping unparks the thread.
            while !s.load(Ordering::Relaxed) {
                record(&w, sample);
                std::thread::park_timeout(Duration::from_secs(1));
            }
        }))
        .map_err(|e| format!("the machine-pressure watcher could not start: {e}"))?;
        Ok(Self {
            stop,
            seen,
            handle: Some(handle),
        })
    }

    /// Starts a new target's window, with a sample taken now.
    pub fn begin_window(&self) {
        forget_window(&self.seen);
        record(&self.seen, sample);
    }

    /// What the current target's window has seen, with a sample taken now.
    pub fn window(&self) -> Seen {
        take_window(&self.seen, sample)
    }

    /// What has been seen so far in the whole run.
    pub fn seen(&self) -> Seen {
        self.seen.lock().map_or(UNREAD, |s| s.run)
    }

    /// Stops the watch and returns what the whole run saw.
    pub fn stop(mut self) -> Seen {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            h.thread().unpark();
            let _ = h.join();
        }
        self.seen()
    }
}

/// What a record that cannot be read says: nothing is known.
const UNREAD: Seen = Seen {
    load_max: None,
    over_full: false,
    unread: true,
};

/// Clears the window's record and keeps the run's. A record that cannot be reached is left as it
/// is, and the next look at it says nothing is known.
fn forget_window(seen: &Mutex<Records>) {
    if let Ok(mut s) = seen.lock() {
        s.window = Some(Seen::default());
    }
}

/// The read and its commit hold the same lock as the window's final snapshot.
fn record(seen: &Mutex<Records>, read: impl FnOnce(&mut PressureFiles) -> Result<(f64, bool), ()>) {
    let Ok(mut records) = seen.lock() else { return };
    read_sample(&mut records, read);
}

fn take_window(
    seen: &Mutex<Records>,
    read: impl FnOnce(&mut PressureFiles) -> Result<(f64, bool), ()>,
) -> Seen {
    let Ok(mut records) = seen.lock() else {
        return UNREAD;
    };
    read_sample(&mut records, read);
    records.window.take().unwrap_or(UNREAD)
}

fn read_sample(
    records: &mut Records,
    read: impl FnOnce(&mut PressureFiles) -> Result<(f64, bool), ()>,
) {
    let value = read(&mut records.pressure_files);
    add_sample(records, value);
}

fn add_sample(s: &mut Records, value: Result<(f64, bool), ()>) {
    let (load, over, unread) = match value {
        Ok((load, over)) => (Some(load), over, false),
        Err(()) => (None, false, true),
    };
    take(&mut s.run, load, over, unread);
    if let Some(window) = &mut s.window {
        take(window, load, over, unread);
    }
}

fn sample(files: &mut PressureFiles) -> Result<(f64, bool), ()> {
    // Fix every input to the pressure decision for the timeout fixtures.
    // Exercise the same thresholds as a real sample on a healthy host.
    #[cfg(feature = "test-sample")]
    if std::env::var_os("FG_TEST_RUNTIME").is_some()
        && let Some(value) = std::env::var_os("FG_TEST_LOAD_PER_CPU")
    {
        let load = match value.to_str() {
            Some("0") => 0.0,
            Some("2") => 2.0,
            _ => return Err(()),
        };
        return Ok((load, over_full(Some(load), Some(1.0), Some(0.0), Some(0.0))));
    }
    let cpus = std::thread::available_parallelism().map_err(|_| ())?.get() as f64;
    let load = host::loadavg().ok_or(())? / cpus;
    let memory = host::available_memory_share().ok_or(())?;
    let cpu = host::pressure("cpu", "some", &mut files.cpu);
    let mem = host::pressure("memory", "full", &mut files.memory);
    let (cpu, mem) = (cpu.map_err(drop)?, mem.map_err(drop)?);
    let over = over_full(Some(load), Some(memory), cpu, mem);
    Ok((load, over))
}

fn take(r: &mut Seen, load: Option<f64>, over: bool, unread: bool) {
    if let Some(l) = load {
        r.load_max = Some(r.load_max.map_or(l, |m: f64| m.max(l)));
    }
    r.over_full |= over;
    r.unread |= unread;
}

/// Whether one sample says the machine is over-full. A reading that is missing says nothing.
fn over_full(
    load: Option<f64>,
    memory: Option<f64>,
    cpu_pressure: Option<f64>,
    memory_pressure: Option<f64>,
) -> bool {
    load.is_some_and(|l| l > OVER_FULL_LOAD)
        || memory.is_some_and(|m| m < OVER_FULL_MEMORY)
        || cpu_pressure.is_some_and(|p| p >= OVER_FULL_CPU_PRESSURE)
        || memory_pressure.is_some_and(|p| p >= OVER_FULL_MEMORY_PRESSURE)
}

#[cfg(test)]
mod tests;
