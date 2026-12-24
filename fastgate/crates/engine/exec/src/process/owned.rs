//! What a run owns, for stopping it when fastgate is told to stop. Ctrl-C, a parent's timeout or a
//! hang-up ends fastgate alone unless it acts: its children run in groups, cgroups or Jobs of their
//! own, so they would keep building and testing at full width and hold the build folder's lock.
//!
//! On SIGINT, SIGTERM or SIGHUP, or a stop its caller requests where those signals do not exist,
//! fastgate stops starting processes, kills every process of the run until none is left, stops the
//! run's slice where it has one, and exits 130, the shell's code for a run stopped by a signal.
//! When it cannot see that every process ended, it says so.

mod aside;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod polite;
mod report;
#[cfg(unix)]
mod uncaught;
#[cfg(not(target_os = "linux"))]
mod unsliced;

pub use aside::{answered_aside, aside};
use fastgate_base::sync::lock;
#[cfg(target_os = "linux")]
use linux as os;
#[cfg(target_os = "linux")]
pub(super) use linux::launch_in;
#[cfg(all(test, target_os = "linux"))]
use linux::record_group;
#[cfg(target_os = "linux")]
pub use linux::{Opened, launch, own, prepare_slice, release};
#[cfg(target_os = "linux")]
pub(crate) use linux::{kill_child, kill_children, launching, terminate_child};
pub use report::{StopReport, on_stop};
#[cfg(unix)]
pub use uncaught::caught;
#[cfg(not(target_os = "linux"))]
use unsliced as os;

#[cfg(unix)]
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
#[cfg(unix)]
use signal_hook::iterator::Signals;
use std::collections::BTreeSet;
#[cfg(unix)]
use std::io;
use std::path::PathBuf;
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

/// Set by the thread that stops the run, before it kills anything.
static STOPPING: AtomicBool = AtomicBool::new(false);
/// Set by the signal's own handler. Whoever stops a whole run signals its tests too, and a test can
/// end before the thread that stops the run gets a processor. Its end is then no red end.
#[cfg(unix)]
static ARRIVED: std::sync::LazyLock<std::sync::Arc<AtomicBool>> =
    std::sync::LazyLock::new(Default::default);
static RETIREMENT_UNKNOWN: AtomicBool = AtomicBool::new(false);

pub fn launches_blocked() -> bool {
    RETIREMENT_UNKNOWN.load(Ordering::SeqCst)
}

pub fn block_launches() {
    RETIREMENT_UNKNOWN.store(true, Ordering::SeqCst);
}

/// Held while a child is started, so a stop waits for a start under way and every later start
/// sees the stop.
static LAUNCH: Mutex<()> = Mutex::new(());

/// The exit code of a run stopped by a signal.
pub const STOPPED_EXIT: i32 = 130;

/// Starts the thread that stops the run on a signal. Called once per process; a later call does
/// nothing.
pub fn install() -> Result<(), String> {
    static INSTALLED: OnceLock<Result<(), String>> = OnceLock::new();
    INSTALLED.get_or_init(install_watcher).clone()
}

#[cfg(unix)]
fn install_watcher() -> Result<(), String> {
    install_watcher_with(|watch| {
        std::thread::Builder::new()
            .name("fastgate signals".into())
            .spawn(watch)
    })
}

/// No signal stops a run here; the caller asks through [`request_stop`] instead.
#[cfg(windows)]
fn install_watcher() -> Result<(), String> {
    Ok(())
}

#[cfg(unix)]
const STOP_SIGNALS: [std::ffi::c_int; 3] = [SIGINT, SIGTERM, SIGHUP];

#[cfg(unix)]
#[doc(hidden)]
pub fn install_watcher_with(
    spawn: impl FnOnce(Box<dyn FnOnce() + Send>) -> io::Result<std::thread::JoinHandle<()>>,
) -> Result<(), String> {
    let mut signals = Signals::new(STOP_SIGNALS)
        .map_err(|e| format!("fastgate could not catch SIGINT, SIGTERM and SIGHUP: {e}"))?;
    spawn(Box::new(move || {
        if signals.forever().next().is_some() {
            stop_run();
        }
    }))
    .map_err(|e| format!("fastgate could not start the signal watcher: {e}"))?;
    // The flag before the event, because a wait that the event wakes reads the flag.
    let mark = |signal| {
        signal_hook::flag::register(signal, std::sync::Arc::clone(&ARRIVED))?;
        signal_hook::low_level::pipe::register(signal, fastgate_base::stop::on_signal()?)
    };
    for signal in STOP_SIGNALS {
        mark(signal).map_err(|e| format!("fastgate could not mark a signal: {e}"))?;
    }
    uncaught::caught();
    Ok(())
}

/// Stops the run as a signal does, on a thread of its own, for a caller that saw a stop asked for
/// where no signal carries it. A second request while the first is under way does nothing.
pub fn request_stop() {
    let started = std::thread::Builder::new()
        .name("fastgate stop".into())
        .spawn(stop_run);
    if started.is_err() {
        stop_run();
    }
}

/// How often a stop watcher asks whether a stop was requested.
const ASK_EVERY: std::time::Duration = std::time::Duration::from_millis(100);

/// Starts a thread that asks `asked` every tenth of a second and stops the run as a signal does
/// once it says yes. It is the stop where the host's backend cannot ask a tree to end, so a
/// cancel reaches this process only as a mark it reads for itself.
pub fn stop_when(asked: impl FnMut() -> bool + Send + 'static) -> Result<(), String> {
    watch_until(asked, stop_run, ASK_EVERY).map(drop)
}

fn watch_until(
    mut asked: impl FnMut() -> bool + Send + 'static,
    then: impl FnOnce() + Send + 'static,
    every: std::time::Duration,
) -> Result<std::thread::JoinHandle<()>, String> {
    std::thread::Builder::new()
        .name("fastgate stop mark".into())
        .spawn(move || {
            while !asked() {
                std::thread::sleep(every);
            }
            then();
        })
        .map_err(|e| format!("fastgate could not start its stop watcher: {e}"))
}

/// Marks the stop, waits out a start under way, ends every process of the run, reports, and exits
/// 130 unless the reporter says the foreground already owns a settled result. Runs once.
fn stop_run() {
    if STOPPING.swap(true, Ordering::SeqCst) {
        return;
    }
    fastgate_base::stop::ask();
    // A start under way ends before anything is killed, so its child is seen.
    drop(LAUNCH.lock());
    aside::wait_for_end();
    let mut retirement = os::stop_everything();
    let captured = super::capture::stop_scopes();
    if retirement.is_ok() && (!captured || launches_blocked()) {
        retirement = Err("a captured scope or an earlier producer has no retirement proof".into());
    }
    if retirement.is_ok() {
        std::mem::take(&mut *lock(&AT_STOP))
            .into_iter()
            .for_each(|work| work());
    }
    let scratch_fault = clean_scratch(retirement.is_err()).err();
    if report::publish(StopReport {
        retirement,
        scratch_fault,
    }) {
        std::process::exit(STOPPED_EXIT);
    }
}

/// Whether a signal asked this process to stop, or it stops its workloads already.
pub fn stopping() -> bool {
    #[cfg(unix)]
    if ARRIVED.load(Ordering::SeqCst) {
        return true;
    }
    STOPPING.load(Ordering::SeqCst)
}

/// Never returns once a signal has arrived. The signal's thread kills the run's processes, so the
/// run's own thread sees its children end and would report them as failures and exit with their
/// code; it waits here instead, and the signal's thread ends the process with exit 130.
pub fn hold_if_stopping() {
    while stopping() {
        std::thread::park();
    }
}

type AtStop = Box<dyn FnOnce() + Send>;
static AT_STOP: Mutex<Vec<AtStop>> = Mutex::new(Vec::new());

/// Work that a stop does once every process of the run is gone and before this one ends, such as
/// returning what the run borrowed outside its own folders. A run that ends by itself skips it.
pub fn at_stop(work: impl FnOnce() + Send + 'static) {
    lock(&AT_STOP).push(Box::new(work));
}

static SCRATCH: Mutex<Option<PathBuf>> = Mutex::new(None);

pub fn own_scratch(path: &std::path::Path) {
    *lock(&SCRATCH) = Some(path.to_owned());
}

// A capture can be live beside the run. Only the primary directory
// receives ordinary group records, but a signal must clean every claim.
static CAPTURES: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

#[cfg(target_os = "linux")]
pub(crate) fn track_capture(path: &std::path::Path) {
    lock(&CAPTURES).insert(path.to_owned());
}

#[cfg(target_os = "linux")]
pub(crate) fn forget_capture(path: &std::path::Path) {
    lock(&CAPTURES).remove(path);
}

fn clean_scratch(keep_records: bool) -> Result<(), String> {
    let mut claims = lock(&CAPTURES).clone();
    claims.extend(lock(&SCRATCH).clone());
    let faults: Vec<_> = claims
        .iter()
        .filter_map(|p| os::clean_scratch(p, keep_records).err())
        .collect();
    if faults.is_empty() {
        Ok(())
    } else {
        Err(faults.join(". "))
    }
}

/// The children fastgate started and has not reaped, by process ID, each the leader of its own
/// group. An unreaped child keeps its ID, so its group can be killed by that ID with no chance of
/// hitting another process, even when the process table cannot be read.
static CHILDREN: Mutex<BTreeSet<i32>> = Mutex::new(BTreeSet::new());

/// What starts a payload, or lets one run, once a check allows it.
pub type Allow<'a> = &'a mut dyn FnMut() -> fastgate_diag::Result<()>;

/// Preflight waits for room, before a start. The handoff takes one fresh reading within it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkPhase {
    Preflight,
    Handoff,
    /// One of many cases starts in a tree that already got its start.
    Case,
}

/// The children started and not yet reaped.
pub fn children() -> BTreeSet<i32> {
    let mut all = BTreeSet::new();
    with_children(|c| all.clone_from(c));
    all
}

/// Reaps a known leader. Direct-child signalling and releasing the PID share the same lock.
pub fn reap(child: Child) -> Result<(), String> {
    reap_status(child).map(drop)
}

/// [`reap`], giving the status the leader ended with.
pub fn reap_status(mut child: Child) -> Result<std::process::ExitStatus, String> {
    let pid = child.id() as i32;
    let mut failure = None;
    let mut status = None;
    let gone = crate::isolation::poll::wait(std::time::Duration::from_secs(5), || {
        with_children(|children| match os::try_wait(&mut child) {
            Ok(Some(ended)) => {
                children.remove(&pid);
                status = Some(ended);
                true
            }
            Ok(None) => {
                if let Err(e) = os::kill_leader(&mut child) {
                    failure = Some(format!("child {pid} could not be stopped: {e}"));
                }
                false
            }
            Err(e) => {
                failure = Some(format!("child {pid} could not be reaped: {e}"));
                true
            }
        })
    });
    if !gone {
        return Err(format!(
            "child {pid} was still alive after the reap deadline"
        ));
    }
    match (failure, status) {
        (Some(why), _) => Err(why),
        (None, Some(status)) => Ok(status),
        (None, None) => Err(format!("child {pid} ended with no status")),
    }
}

pub(super) fn with_children<T>(f: impl FnOnce(&mut BTreeSet<i32>) -> T) -> T {
    f(&mut lock(&CHILDREN))
}

#[cfg(all(test, target_os = "linux"))]
mod record_snapshot;

#[cfg(all(test, target_os = "linux"))]
mod handoff_tests {
    use super::*;
    use fastgate_diag::{Diagnostic, codes};
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::sync::mpsc::sync_channel;
    use std::time::{Duration, Instant};

    #[test]
    fn pressure_during_the_launch_lock_wait_refuses_the_payload() {
        let scratch = tempfile::tempdir().expect("private launch scratch");
        let marker = scratch.path().join("payload-ran");
        let pressure = AtomicBool::new(false);
        let (staged, ready) = sync_channel(0);
        let (resume, move_to_gate) = sync_channel(0);
        let (released, previous_lock_released) = sync_channel(0);
        let fault = |error: &io::Error| {
            Diagnostic::error(&codes::run::CANNOT_START, error.to_string()).boxed()
        };
        std::thread::scope(|scope| {
            let marker = &marker;
            let pressure = &pressure;
            let scratch = scratch.path();
            let start = scope.spawn(move || {
                launch_in(
                    || {
                        Command::new("sh")
                            .args([
                                "-c",
                                "read -r word && test \"$word\" = start && : > \"$1\"",
                                "fixture",
                            ])
                            .arg(marker)
                            .process_group(0)
                            .stdin(Stdio::piped())
                            .spawn()
                    },
                    Some(scratch),
                    Some(Instant::now() + Duration::from_secs(10)),
                    |_| {
                        assert!(!pressure.load(Ordering::Relaxed), "room at preflight");
                        staged.send(()).unwrap();
                        move_to_gate.recv().unwrap();
                        Ok(())
                    },
                    |_, allow| {
                        previous_lock_released.recv().unwrap();
                        assert!(
                            LAUNCH.try_lock().is_err(),
                            "the final read must be inside the gate"
                        );
                        if pressure.load(Ordering::Relaxed) {
                            Err(Diagnostic::error(
                                &codes::queue::FLOOR_BROKEN,
                                "fixture reserve fell",
                            )
                            .boxed())
                        } else {
                            allow()
                        }
                    },
                    fault,
                )
            });
            ready.recv().unwrap();
            let held = lock(&LAUNCH);
            resume.send(()).unwrap();
            pressure.store(true, Ordering::Relaxed);
            drop(held);
            released.send(()).unwrap();
            let why = start
                .join()
                .unwrap()
                .expect_err("pressure refuses the gated producer");
            assert_eq!(why.code.id, codes::queue::FLOOR_BROKEN.id);
            assert!(!marker.exists(), "a producer ran after admission changed");
        });
    }
}

/// While it lives, this process adopts the orphaned descendants of its children where the host
/// lets a process do so, so a tree that outlives its leader stays countable here.
#[cfg(target_os = "linux")]
pub type Adopting = crate::isolation::group::reaper::Reaper;

/// While it lives, this process adopts the orphaned descendants of its children where the host
/// lets a process do so; here each producer's own unit holds its tree instead.
#[cfg(not(target_os = "linux"))]
pub struct Adopting;

/// Starts adopting the orphaned descendants of this process's children.
pub fn adopt_orphans() -> Result<Adopting, String> {
    #[cfg(target_os = "linux")]
    return crate::isolation::group::reaper::Reaper::start();
    #[cfg(not(target_os = "linux"))]
    return Ok(Adopting);
}

#[cfg(test)]
mod stop_watch_tests {
    use super::watch_until;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Arc, mpsc};
    use std::time::Duration;

    #[test]
    fn the_watcher_stops_the_run_once_and_only_after_a_stop_is_asked_for() {
        let asks = Arc::new(AtomicU32::new(0));
        let counted = Arc::clone(&asks);
        let (stopped, seen) = mpsc::channel();
        let watcher = watch_until(
            move || counted.fetch_add(1, Ordering::SeqCst) + 1 >= 3,
            move || stopped.send(()).expect("report the stop"),
            Duration::from_millis(1),
        )
        .expect("the watcher starts");
        seen.recv_timeout(Duration::from_secs(10))
            .expect("the stop ran");
        watcher.join().expect("the watcher ends after its stop");
        assert_eq!(asks.load(Ordering::SeqCst), 3);
        assert!(seen.try_recv().is_err(), "the stop ran once");
    }
}
