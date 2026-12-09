//! The gatherer: reads every part on its own clock and assembles the document. The machine is read
//! at every tick; the queue and fastgate's share too, or a second less often for every few entries
//! the queue holds, with the time they were read. The store's runs and target times are
//! read again only when its files changed, and at most every few seconds; its case lists, which
//! walk every case row, only while someone wants them and at most every few minutes; the config
//! and the global limits every few seconds; the capabilities once, because one check starts a
//! process, and again on a refresh; the build folders rarely, on a thread of their own. So a
//! view that asks once a second costs little, and each slow part carries the time it was read.

mod insights;

use crate::doc::{Builds, Capability, CaseLists, FORMAT, Part, Point, Remote, Status};
use crate::read::{self, history, millis};
use crate::stored::{Stored, stamp};
use fastgate_queue::{CpuWindow, Limits};
use fastgate_workspace::config::LoadOptions;
use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

/// The store's runs and target times are read again no sooner than this after its files change.
const STORE_EVERY: Duration = Duration::from_secs(10);
/// The case lists are read again no sooner than this after the store's files change. One read
/// walks every case row: about 0.4 s of CPU with three projects of four targets at their kept
/// runs, so a view showing them stays under 1% of a core even while runs land every few seconds.
const CASES_EVERY: Duration = Duration::from_secs(180);
/// The config and the global limits are read this often.
const CONFIG_EVERY: Duration = Duration::from_secs(10);
/// The build folders are walked this often, because one can hold a million files.
const BUILDS_EVERY: Duration = Duration::from_secs(30 * 60);
/// A view asks about once a second, a little early or late; with half a tick of slack, a queue
/// on an n-second clock is read at every n-th tick.
const TICK_SLACK: Duration = Duration::from_millis(500);
/// How long the charts look back.
const RECENT: Duration = Duration::from_secs(300);

/// How the build folders are measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disk {
    /// Not at all: the part says how to ask for it.
    Skip,
    /// Before the document is returned, for a one-shot command that asked.
    Wait,
    /// On a thread, for a long-lived view; the document shows the last measure.
    Background,
}

/// What the gatherer reads.
pub struct Setup {
    /// fastgate's home, or why it cannot be found.
    pub home: Result<PathBuf, String>,
    /// The folder the view was started in.
    pub folder: PathBuf,
    /// How the folder's config loads, or `None` to read none.
    pub config: Option<LoadOptions>,
    /// The version of fastgate that gathers.
    pub version: String,
    pub disk: Disk,
    /// Read the case lists from the first document. A live view asks for them only while it
    /// shows them, with [`Gatherer::want_cases`].
    pub cases: bool,
}

/// Keeps the readers' state between ticks.
pub struct Gatherer {
    setup: Setup,
    window: CpuWindow,
    queue: read::queue::QueueReader,
    /// The last look at the queue and when it was taken, kept until its clock says read again.
    last_look: Option<(Instant, read::queue::Look)>,
    /// Measures the machine alone at a tick that keeps the last look. It is apart from `window`,
    /// because a reading without the leases' counters would leave the next look's runs unmeasured.
    machine_window: CpuWindow,
    slow: Option<Slow>,
    store: Option<Stored<history::Read>>,
    /// The failed cases of runs already read, so a store read looks only at new runs' cases.
    failures: fastgate_store::timings::KnownFailures,
    cases: Option<Stored<CaseLists>>,
    cases_wanted: bool,
    insights: insights::Reader,
    builds: Arc<Mutex<Option<Part<Builds>>>>,
    builds_started: Option<Instant>,
    /// Set while a walk of the build folders runs on its thread, so only one runs at a time and
    /// an older walk cannot overwrite a newer one.
    walking: Arc<AtomicBool>,
    /// Read once, and again after a refresh.
    capabilities: Option<Vec<Capability>>,
    recent: VecDeque<Point>,
}

/// The parts read every few seconds.
struct Slow {
    at: Instant,
    limits: Result<Limits, String>,
    config: read::config::Read,
}

impl Gatherer {
    pub fn new(setup: Setup) -> Self {
        Self {
            cases_wanted: setup.cases,
            setup,
            window: CpuWindow::default(),
            queue: read::queue::QueueReader::default(),
            last_look: None,
            machine_window: CpuWindow::default(),
            slow: None,
            store: None,
            failures: fastgate_store::timings::KnownFailures::default(),
            cases: None,
            insights: insights::Reader::default(),
            builds: Arc::new(Mutex::new(None)),
            builds_started: None,
            walking: Arc::new(AtomicBool::new(false)),
            capabilities: None,
            recent: VecDeque::new(),
        }
    }

    /// Reads the slow parts again at the next tick, as a view's refresh key asks.
    pub fn refresh_all(&mut self) {
        self.last_look = None;
        self.slow = None;
        self.store = None;
        self.failures = fastgate_store::timings::KnownFailures::default();
        self.cases = None;
        self.insights = insights::Reader::default();
        // A walk already running answers this ask too.
        if !self.walking.load(Ordering::Acquire) {
            self.builds_started = None;
        }
        self.capabilities = None;
    }

    /// Whether the case lists are read: a view asks for them while it shows them. The last read
    /// stays in the document, with the time it was read.
    pub fn want_cases(&mut self, wanted: bool) {
        self.cases_wanted = wanted;
    }

    /// The document now.
    pub fn gather(&mut self) -> Status {
        let now = Instant::now();
        let at_ms = now_ms();
        self.refresh_slow(now, at_ms);
        self.refresh_store(now, at_ms);
        let look = self.look(now, at_ms);
        let machine = Part::from_result(read::machine::read(look.busy_threads));
        let builds = self.builds(&look.queue, at_ms);
        let parts = StoreParts::of(self.store.as_ref().map(|s| &s.read), self.cases_part());
        let config = self.slow.as_ref().map(|s| &s.config);
        let status = Status {
            format: FORMAT,
            at_ms,
            fastgate: self.setup.version.clone(),
            host: read::machine::host(),
            folder: self.setup.folder.clone(),
            analytics: match parts.projects {
                Ok(projects) => {
                    Part::Read(history::analytics(projects, &look.share, builds, at_ms))
                }
                Err(why) => Part::Unknown { why },
            },
            insights: Some(self.insights.get(&self.setup.home, config, now, at_ms)),
            capabilities: self
                .capabilities
                .get_or_insert_with(read::capabilities::read)
                .clone(),
            config: config.map_or_else(
                || Part::Unknown {
                    why: "not read yet".into(),
                },
                |c| c.view.clone(),
            ),
            remote: Remote::none_configured(),
            recent: Vec::new(),
            history: parts.history,
            timings: parts.timings,
            machine,
            queue: look.queue,
            share: look.share,
        };
        self.remember(status)
    }

    /// The last look while the queue's clock says it is not due, with the machine's busy threads
    /// measured now; otherwise a new look.
    fn look(&mut self, now: Instant, at_ms: u64) -> read::queue::Look {
        if let Some((at, kept)) = &self.last_look
            && now.duration_since(*at) + TICK_SLACK < Duration::from_millis(kept.every_ms())
        {
            let mut kept = kept.clone();
            kept.busy_threads = self.machine_window.machine().map_err(|d| d.cause.clone());
            return kept;
        }
        let look = self.read_queue(at_ms);
        self.last_look = Some((now, look.clone()));
        look
    }

    /// The queue and the share, with each run's usual time from the store.
    fn read_queue(&mut self, at_ms: u64) -> read::queue::Look {
        let read = self
            .store
            .as_ref()
            .and_then(|s| s.read.as_ref().ok())
            .and_then(Option::as_ref);
        let usual = |project: &str, target: &str| {
            read?
                .targets
                .iter()
                .find_map(|t| (t.project == project && t.target == target).then_some(t.p50_ms))
        };
        let limits = self.slow.as_ref().map_or_else(
            || Err("the global limits were not read".to_owned()),
            |s| s.limits.clone(),
        );
        match (self.setup.home.clone(), limits) {
            (Ok(home), Ok(limits)) => {
                let dir = fastgate_store::Area::Queue.path(&home);
                self.queue
                    .look(&dir, &limits, &mut self.window, &usual, at_ms)
            }
            (Err(why), _) | (_, Err(why)) => read::queue::Look {
                queue: Part::Unknown { why: why.clone() },
                share: Part::Unknown { why },
                busy_threads: self.window.machine().map_err(|d| d.cause.clone()),
            },
        }
    }

    /// Keeps a point for the charts and gives the document the last minutes.
    fn remember(&mut self, mut status: Status) -> Status {
        let machine = status.machine.read();
        let share = status.share.read();
        self.recent.push_back(Point {
            at_ms: status.at_ms,
            busy_threads: machine.and_then(|m| m.busy_threads),
            memory_available: machine.map(|m| m.memory_available),
            fastgate_cpu: share.and_then(|s| s.cpu_threads),
            fastgate_memory: share.and_then(|s| s.memory),
        });
        let oldest = status.at_ms.saturating_sub(millis(RECENT));
        while self.recent.front().is_some_and(|p| p.at_ms < oldest) {
            self.recent.pop_front();
        }
        status.recent = self.recent.iter().cloned().collect();
        status
    }

    fn refresh_slow(&mut self, now: Instant, at_ms: u64) {
        if self
            .slow
            .as_ref()
            .is_some_and(|s| now - s.at < CONFIG_EVERY)
        {
            return;
        }
        let limits = self.setup.home.clone().and_then(|home| {
            let global = fastgate_workspace::config::load_global(&home).map_err(|faults| {
                faults
                    .iter()
                    .map(|d| d.cause.clone())
                    .collect::<Vec<_>>()
                    .join("; ")
            })?;
            let parsed = global.global.reserve.limits().map_err(|d| d.cause)?;
            Ok(Limits {
                reserve_cpu: parsed.cpu,
                reserve_memory: parsed.memory,
                memory_floor: parsed.memory_floor,
                disk_floor: parsed.disk_floor,
                starve_after: parsed.starve_after,
            })
        });
        let config = match &self.setup.config {
            Some(options) => read::config::read(options, at_ms),
            None => read::config::Read::from_view(Part::None {
                why: "no config was asked for".into(),
            }),
        };
        self.slow = Some(Slow {
            at: now,
            limits,
            config,
        });
    }

    fn refresh_store(&mut self, now: Instant, at_ms: u64) {
        let Ok(home) = &self.setup.home else {
            return;
        };
        let stamp = stamp(home);
        if !Stored::stands(self.store.as_ref(), &stamp, now, STORE_EVERY) {
            let known = &mut self.failures;
            let read = Stored::read(home, stamp, now, |r| history::read(r, at_ms, known));
            self.store = Some(read);
        }
        if self.cases_wanted && !Stored::stands(self.cases.as_ref(), &stamp, now, CASES_EVERY) {
            let read = Stored::read(home, stamp, now, |r| history::read_cases(r, at_ms));
            self.cases = Some(read);
        }
    }

    /// The case lists as last read, or why there are none.
    fn cases_part(&self) -> Part<CaseLists> {
        match self.cases.as_ref().map(|s| &s.read) {
            Some(Ok(Some(lists))) => Part::Read(lists.clone()),
            Some(Ok(None)) => Part::None {
                why: "no runs yet: the store holds no timings".into(),
            },
            Some(Err(why)) => Part::Unknown { why: why.clone() },
            None if self.cases_wanted => Part::None {
                why: "not read yet".into(),
            },
            None => Part::None {
                why: "not read: a live view reads the case lists only while it shows them; \
                      `fastgate status --machine` reads them"
                    .into(),
            },
        }
    }

    /// The build folders' part: measured now, on a thread, or not at all, as the setup says.
    fn builds(&mut self, queue: &Part<crate::doc::QueueView>, at_ms: u64) -> Part<Builds> {
        let due = self
            .builds_started
            .is_none_or(|at| at.elapsed() >= BUILDS_EVERY);
        if self.setup.disk == Disk::Skip {
            return Part::None {
                why: "not measured: `fastgate status --machine --disk` measures them".into(),
            };
        }
        if !due || self.walking.load(Ordering::Acquire) {
            return self.measured();
        }
        self.builds_started = Some(Instant::now());
        let read = self
            .store
            .as_ref()
            .and_then(|s| s.read.as_ref().ok())
            .and_then(Option::as_ref);
        let roots = roots(&self.setup.folder, queue, read);
        match self.setup.disk {
            Disk::Skip => {}
            Disk::Wait => {
                let measured = Part::Read(crate::builds::measure(&roots, at_ms));
                *lock(&self.builds) = Some(measured);
            }
            Disk::Background => {
                let slot = Arc::clone(&self.builds);
                let walking = Arc::clone(&self.walking);
                walking.store(true, Ordering::Release);
                let started = std::thread::Builder::new()
                    .name("fastgate-builds".into())
                    .spawn(move || {
                        let measured = crate::builds::measure(&roots, now_ms());
                        *lock(&slot) = Some(Part::Read(measured));
                        walking.store(false, Ordering::Release);
                    });
                if let Err(why) = started {
                    self.walking.store(false, Ordering::Release);
                    *lock(&self.builds) = Some(Part::Unknown {
                        why: format!("the measuring thread could not start: {why}"),
                    });
                }
            }
        }
        self.measured()
    }

    /// The last measure of the build folders, or unknown while the first is running.
    fn measured(&self) -> Part<Builds> {
        lock(&self.builds).clone().unwrap_or_else(|| Part::Unknown {
            why: "the build folders are being measured".into(),
        })
    }
}

/// The history, timings and per-project parts from one read of the store.
struct StoreParts {
    history: Part<crate::doc::History>,
    timings: Part<crate::doc::Timings>,
    /// The projects, or why the store could not be read.
    projects: Result<Vec<crate::doc::ProjectStats>, String>,
}

impl StoreParts {
    fn of(store: Option<&Result<Option<history::Read>, String>>, cases: Part<CaseLists>) -> Self {
        let unknown = |why: String| Self {
            history: Part::Unknown { why: why.clone() },
            timings: Part::Unknown { why: why.clone() },
            projects: Err(why),
        };
        match store {
            Some(Ok(Some(read))) => Self {
                history: Part::Read(read.history.clone()),
                timings: Part::Read(crate::doc::Timings {
                    targets: read.targets.clone(),
                    cases,
                    read_at_ms: read.history.read_at_ms,
                }),
                projects: Ok(read.projects.clone()),
            },
            Some(Ok(None)) => {
                let why = "no runs yet: the store holds no timings".to_owned();
                Self {
                    history: Part::None { why: why.clone() },
                    timings: Part::None { why },
                    projects: Ok(Vec::new()),
                }
            }
            Some(Err(why)) => unknown(why.clone()),
            None => unknown("fastgate's home could not be found".to_owned()),
        }
    }
}

/// The worktrees in view, each with the project that named it: the folder itself, every run and
/// waiting run, and every run the store keeps.
fn roots(
    folder: &std::path::Path,
    queue: &Part<crate::doc::QueueView>,
    read: Option<&history::Read>,
) -> BTreeMap<PathBuf, String> {
    let mut roots = BTreeMap::new();
    if let Some(read) = read {
        for run in &read.history.runs {
            roots.insert(PathBuf::from(&run.worktree), run.project.clone());
        }
    }
    if let Some(q) = queue.read() {
        for r in &q.running {
            roots.insert(r.worktree.clone(), r.project.clone());
        }
        for w in &q.waiting {
            roots.insert(w.worktree.clone(), w.project.clone());
        }
    }
    if let Ok(top) = fastgate_workspace::git::Repo::open(folder).map(|r| r.top) {
        roots.entry(top).or_insert_with(String::new);
    }
    roots.retain(|path, _| path.is_absolute());
    roots
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Milliseconds since the Unix epoch.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, millis)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gatherer() -> Gatherer {
        Gatherer::new(Setup {
            home: Err("no home in this test".into()),
            folder: PathBuf::from("/"),
            config: None,
            version: "0.0.0".into(),
            disk: Disk::Background,
            cases: false,
        })
    }

    #[test]
    fn the_case_lists_say_why_they_were_not_read_until_a_view_wants_them() {
        let mut g = gatherer();
        let why = |g: &Gatherer| match g.cases_part() {
            Part::None { why } => why,
            other => panic!("expected none, got {other:?}"),
        };
        assert!(why(&g).contains("only while it shows them"), "{}", why(&g));
        g.want_cases(true);
        assert_eq!(why(&g), "not read yet");
    }

    #[test]
    fn a_refresh_while_the_build_folders_are_walked_starts_no_second_walk() {
        let mut g = gatherer();
        g.builds_started = Some(Instant::now());
        g.walking.store(true, Ordering::Release);
        g.refresh_all();
        assert!(
            g.builds_started.is_some(),
            "the running walk answers the refresh"
        );
        g.walking.store(false, Ordering::Release);
        g.refresh_all();
        assert!(
            g.builds_started.is_none(),
            "with no walk running, a refresh walks again"
        );
    }
}
