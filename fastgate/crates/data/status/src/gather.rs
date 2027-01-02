//! The gatherer: reads every part on its own clock and assembles the document. The machine is read
//! at every tick; the queue and fastgate's share too, or a second less often for every few entries
//! the queue holds, with the time they were read. The store's runs and target times are
//! read again only when its files changed, and at most every few seconds; its case lists, which
//! walk every case row, only while someone wants them and at most every few minutes; the kept
//! commands added up, only while someone wants them and at most every half minute; the config
//! and the global limits every few seconds; the capabilities once, because one check starts a
//! process, and again on a refresh; the build folders rarely, on a thread of their own. The
//! documents between two reads of a large part share that read, never a copy. So a view that asks
//! once a second costs little, and each slow part carries the time it was read.

mod activity;
mod commands;
mod disks;
mod first;
mod insights;
mod lists;
mod local;
mod past;
mod roots;
mod secrets;
mod stored_parts;
mod temporary;
mod vulnerabilities;
mod window;

pub use commands::Runs;

use crate::doc::{
    BEING_MEASURED, Builds, CASES_NOT_ASKED, Capability, CaseLists, ConfigView, Disks, FORMAT,
    Listed, NOT_READ, Part, Point, ProjectInsights, Remote, RunsAsk, RunsFrom, RunsWanted,
    SecretChecks, Shared, Status, TemporaryProjects, Vulnerabilities,
};
use crate::read::{self, history};
use crate::stored::{Stored, stamp};
use fastgate_base::sync::lock;
use fastgate_base::time::{millis, now_ms};
use fastgate_queue::CpuWindow;
use fastgate_schedule::Limits;
use fastgate_workspace::config::LoadOptions;
use fastgate_workspace::config::keys::global::RetentionSection;
use fastgate_workspace::config::keys::vulnerabilities::GlobalVulnerabilitiesSection;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The store's runs and target times are read again no sooner than this after its files change.
const STORE_EVERY: Duration = Duration::from_secs(10);
/// After a run left the queue the next write is most likely its own record, so it is read at once.
const STORE_AFTER_A_RUN: Duration = Duration::ZERO;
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
const RECENT: Duration = Duration::from_secs(600);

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
    /// Read all that a one-shot document lists: the finished runs, the times of every target and
    /// the numbers of each project, which no page of a live view shows, and the case lists, which
    /// a live view asks for only while it shows them, with [`Gatherer::want_cases`].
    pub whole: bool,
    /// How many of the newest commands the document lists.
    pub runs: Runs,
}

type Measure = fn(
    &std::path::Path,
    Option<RetentionSection>,
    Option<crate::SpaceLevel>,
) -> Result<crate::Storage, String>;

/// Keeps the readers' state between ticks.
pub struct Gatherer {
    setup: Setup,
    storage: Option<Measure>,
    window: CpuWindow,
    queue: read::queue::QueueReader,
    /// The last look at the queue and when it was taken, kept until its clock says read again.
    last_look: Option<(Instant, read::queue::Look)>,
    /// Measures the machine alone at a tick that keeps the last look. It is apart from `window`,
    /// because a reading without the leases' counters would leave the next look's runs unmeasured.
    machine_window: CpuWindow,
    slow: Option<Slow>,
    store: Option<Stored<history::Read>>,
    /// A run left the queue since the store was read.
    ended: bool,
    cases: Option<Stored<Shared<CaseLists>>>,
    cases_wanted: bool,
    insights: insights::Reader,
    vulnerabilities: vulnerabilities::Reader,
    secrets: secrets::Reader,
    temporary: temporary::Reader,
    commands: commands::Reader,
    /// Whose newest commands the document lists, and how many: `[retention] listed-runs`.
    listed: Listed,
    /// How many days of commands the store is told to keep: `[retention] history-days`.
    keep_days: u32,
    activity: activity::Reader,
    runs_window: window::Reader,
    project_runs: lists::Reader,
    checkout_runs: lists::Reader,
    /// What the view asked for of the two lists before.
    runs_wanted: RunsWanted,
    disks: disks::Reader,
    local: local::Reader,
    builds: Arc<Mutex<Option<Part<Shared<Builds>>>>>,
    builds_started: Option<Instant>,
    /// Set while a walk of the build folders runs on its thread, so only one runs at a time and
    /// an older walk cannot overwrite a newer one.
    walking: Arc<AtomicBool>,
    /// Read once, and again after a refresh.
    capabilities: Option<Vec<Capability>>,
    /// The operating system, which does not change while fastgate runs.
    system: Option<String>,
    recent: VecDeque<Point>,
    past: past::Past,
}

/// The parts that a live document reads itself, each on its own clock.
struct Live {
    machine: Part<crate::doc::Machine>,
    queue: Part<crate::doc::QueueView>,
    share: Part<crate::doc::Share>,
    builds: Part<Shared<Builds>>,
    disks: Part<Disks>,
    insights: Part<Shared<ProjectInsights>>,
    vulnerabilities: Part<Shared<Vulnerabilities>>,
    secrets: Part<Shared<SecretChecks>>,
    temporary: Part<TemporaryProjects>,
}

/// Whether a run that held a lease is there no more.
fn one_left(before: &Part<crate::doc::QueueView>, now: &Part<crate::doc::QueueView>) -> bool {
    let (Part::Read(before), Part::Read(now)) = (before, now) else {
        return false;
    };
    let runs = before.running.iter();
    runs.map(|old| &old.run)
        .any(|old| !now.running.iter().any(|new| new.run == *old))
}

/// The parts read every few seconds.
struct Slow {
    at: Instant,
    limits: Result<Limits, String>,
    ram: Option<fastgate_workspace::config::global::RamSection>,
    retention: Option<RetentionSection>,
    vulnerabilities: Result<GlobalVulnerabilitiesSection, String>,
    config: Part<ConfigView>,
}

impl Gatherer {
    pub fn new(setup: Setup) -> Self {
        Self {
            cases_wanted: setup.whole,
            listed: read::commands::every_project(setup.runs),
            keep_days: commands::keep_days(None),
            setup,
            window: CpuWindow::default(),
            queue: read::queue::QueueReader::default(),
            last_look: None,
            machine_window: CpuWindow::default(),
            slow: None,
            store: None,
            ended: false,
            cases: None,
            insights: insights::Reader::default(),
            vulnerabilities: vulnerabilities::Reader::default(),
            secrets: secrets::Reader::default(),
            temporary: temporary::Reader::default(),
            commands: commands::Reader::default(),
            activity: activity::Reader::default(),
            runs_window: window::Reader::default(),
            project_runs: lists::Reader::default(),
            checkout_runs: lists::Reader::default(),
            runs_wanted: RunsWanted::default(),
            disks: disks::Reader::default(),
            local: local::Reader::default(),
            storage: None,
            builds: Arc::new(Mutex::new(None)),
            builds_started: None,
            walking: Arc::new(AtomicBool::new(false)),
            capabilities: None,
            system: read::machine::system(),
            recent: VecDeque::new(),
            past: past::Past::default(),
        }
    }

    /// Reads the slow parts again at the next tick, as a view's refresh key asks.
    pub fn refresh_all(&mut self) {
        self.last_look = None;
        self.slow = None;
        self.store = None;
        self.cases = None;
        self.insights = insights::Reader::default();
        self.vulnerabilities = vulnerabilities::Reader::default();
        self.secrets = secrets::Reader::default();
        self.temporary = temporary::Reader::default();
        self.commands = commands::Reader::default();
        self.activity.forget();
        self.project_runs.forget();
        self.checkout_runs.forget();
        self.disks = disks::Reader::default();
        self.local = local::Reader::default();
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

    /// The runs a view shows: the document's list without the projects it hides, and the lists it
    /// asks for beside that one. The last read of each stays in the document.
    pub fn want_runs(&mut self, wanted: RunsWanted) {
        self.listed.without.clone_from(&wanted.without);
        self.runs_wanted = wanted;
    }

    /// Whether the kept commands are added up for the activity: a view asks while it shows it,
    /// and a one-shot document asks once. The last read stays in the document, with the time it
    /// was read.
    pub fn want_activity(&mut self, wanted: bool) {
        self.activity.want(wanted);
    }

    /// The window of the list of runs a view shows: read at once when the ask changes, and again
    /// when the store changes. `None` while no list of runs shows.
    pub fn want_runs_window(&mut self, ask: Option<RunsAsk>) {
        self.runs_window.want(ask);
    }

    /// Measure the project's part of the home with the build folders, on their clock.
    pub fn with_storage(mut self, measure: Measure) -> Self {
        self.storage = Some(measure);
        self
    }

    /// The document now.
    pub fn gather(&mut self) -> Status {
        let now = Instant::now();
        let at_ms = now_ms();
        self.refresh_slow(now, at_ms);
        self.refresh_store(now, at_ms);
        let look = self.look(now, at_ms);
        let machine = Part::from_result(read::machine::read(
            look.busy_threads,
            look.ram_cache,
            self.slow.as_ref().and_then(|s| s.ram.as_ref()),
        ));
        let home = self.setup.home.as_deref().ok();
        let folders = [
            ("home", home),
            ("folder", Some(self.setup.folder.as_path())),
        ];
        let mut disks = self.disks.get(&folders, self.commands.disks(), now, at_ms);
        let floor = self
            .slow
            .as_ref()
            .and_then(|s| s.limits.as_ref().ok())
            .map(|l| l.disk_floor);
        if self.setup.disk != Disk::Skip
            && let Some(read) = disks.read_mut()
        {
            for folder in &mut read.folders {
                folder.assess(floor);
            }
        }
        let level = disks.read().and_then(Disks::home).and_then(|f| f.level);
        let builds = self.builds(&look.queue, at_ms, level);
        let insights = self.insights.get(&self.setup.home, now, at_ms);
        let set = self.slow.as_ref().map(|s| &s.vulnerabilities);
        let vulnerabilities = (self.vulnerabilities).get(&self.setup.home, set, now, at_ms);
        let temporary = self.temporary.get(&self.setup.home, now, at_ms);
        let live = Live {
            machine,
            queue: look.queue,
            share: look.share,
            builds,
            disks,
            insights,
            vulnerabilities,
            secrets: self.secrets.get(&self.setup.home, now, at_ms),
            temporary,
        };
        let status = self.document(live, now, at_ms);
        self.remember(status)
    }

    /// The document of these live parts and the last read of the others.
    fn document(&mut self, live: Live, now: Instant, at_ms: u64) -> Status {
        let store = self.store.as_ref().map(|s| &s.read);
        let parts = stored_parts::StoreParts::of(store, self.cases_part(), self.setup.whole);
        let oldest_ms = self.commands.oldest_ms();
        let config = self.slow.as_ref().map(|s| &s.config);
        Status {
            format: FORMAT,
            at_ms,
            fastgate: self.setup.version.clone(),
            host: read::machine::host(),
            system: self.system.clone(),
            local: self.local.get(oldest_ms, now, at_ms),
            folder: self.setup.folder.clone(),
            analytics: match parts.projects {
                Ok(projects) => Part::Read(history::analytics(
                    projects,
                    &live.share,
                    live.builds,
                    at_ms,
                )),
                Err(why) => Part::Unknown { why },
            },
            insights: live.insights,
            vulnerabilities: live.vulnerabilities,
            secrets: Some(live.secrets),
            temporary: live.temporary,
            commands: self.commands.part(),
            disks: live.disks,
            activity: self.activity.part(),
            runs_window: self.runs_window.part(),
            project_runs: self.project_runs.part(),
            checkout_runs: self.checkout_runs.part(),
            capabilities: self
                .capabilities
                .get_or_insert_with(read::capabilities::read)
                .clone(),
            config: config.map_or_else(
                || Part::Unknown {
                    why: NOT_READ.into(),
                },
                Clone::clone,
            ),
            remote: Remote::none_configured(),
            recent: Vec::new(),
            history: parts.history,
            timings: parts.timings,
            machine: live.machine,
            queue: live.queue,
            share: live.share,
        }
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
        let before = self.last_look.as_ref().map(|(_, look)| &look.queue);
        self.ended |= before.is_some_and(|before| one_left(before, &look.queue));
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
                ram_cache: None,
                queue: Part::Unknown { why: why.clone() },
                share: Part::Unknown { why },
                busy_threads: self.window.machine().map_err(|d| d.cause.clone()),
            },
        }
    }

    /// Keeps a point for the charts and gives the document the last minutes.
    fn remember(&mut self, mut status: Status) -> Status {
        if let Some(queue) = status.queue.read_mut() {
            self.past.keep(queue);
        }
        let machine = status.machine.read();
        let share = status.share.read();
        // After the clock is set back, the points before that lie ahead and fit on no chart.
        self.recent.retain(|p| p.at_ms <= status.at_ms);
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
        let global = self.setup.home.clone().and_then(|home| {
            fastgate_workspace::config::load_global(&home).map_err(|faults| {
                let causes: Vec<_> = faults.iter().map(|d| d.cause.clone()).collect();
                causes.join("; ")
            })
        });
        let limits = global.as_ref().map_err(Clone::clone).and_then(|global| {
            let parsed = global.global.reserve.limits().map_err(|d| d.cause)?;
            Ok(Limits::new(
                parsed.cpu,
                parsed.memory,
                parsed.memory_floor,
                parsed.disk_floor,
                parsed.starve_after,
            ))
        });
        let vulnerabilities = global.as_ref().map_err(Clone::clone);
        let vulnerabilities = vulnerabilities.map(|global| global.global.vulnerabilities.clone());
        if self.setup.runs == Runs::Setting {
            self.listed.limit = commands::listed_runs(global.as_ref().ok());
        }
        self.keep_days = commands::keep_days(global.as_ref().ok());
        let config = match &self.setup.config {
            Some(options) => read::config::read(options, at_ms),
            None => Part::None {
                why: "no config was asked for".into(),
            },
        };
        self.slow = Some(Slow {
            ram: global.as_ref().ok().map(|g| g.global.ram.clone()),
            retention: global.ok().map(|g| g.global.retention),
            at: now,
            limits,
            vulnerabilities,
            config,
        });
    }

    fn refresh_store(&mut self, now: Instant, at_ms: u64) {
        let Ok(home) = &self.setup.home else {
            return;
        };
        let stamp = stamp(home);
        let every = if self.ended {
            STORE_AFTER_A_RUN
        } else {
            STORE_EVERY
        };
        if !Stored::stands(self.store.as_ref(), stamp, now, every) {
            self.ended = false;
            let whole = self.setup.whole;
            let read = Stored::read(home, stamp, now, |r| history::read(r, at_ms, whole));
            self.store = Some(read);
        }
        let (listed, times) = ((every, &self.listed, self.keep_days), (now, at_ms));
        self.commands.refresh(home, stamp, times, listed);
        self.activity
            .refresh(home, stamp, (now, at_ms), self.keep_days);
        self.runs_window.refresh(home, stamp, (now, at_ms), every);
        let RunsWanted {
            without,
            project,
            checkouts,
        } = &self.runs_wanted;
        self.project_runs
            .want(project.as_ref().map(|project| RunsFrom::Project {
                project: project.clone(),
                limit: self.listed.limit,
            }));
        self.checkout_runs
            .want(checkouts.then(|| RunsFrom::Checkouts {
                without: without.clone(),
            }));
        for list in [&mut self.project_runs, &mut self.checkout_runs] {
            list.refresh(home, stamp, (now, at_ms), every);
        }
        if self.cases_wanted && !Stored::stands(self.cases.as_ref(), stamp, now, CASES_EVERY) {
            let read = Stored::read(home, stamp, now, |r| {
                history::read_cases(r, at_ms).map(Shared::from)
            });
            self.cases = Some(read);
        }
    }

    /// The case lists as last read, or why there are none.
    fn cases_part(&self) -> Part<Shared<CaseLists>> {
        match self.cases.as_ref().map(|s| &s.read) {
            Some(Ok(Some(lists))) => Part::Read(lists.clone()),
            Some(Ok(None)) => Part::None {
                why: "no runs yet: the store holds no timings".into(),
            },
            Some(Err(why)) => Part::Unknown { why: why.clone() },
            None if self.cases_wanted => Part::None {
                why: NOT_READ.into(),
            },
            None => Part::None {
                why: CASES_NOT_ASKED.into(),
            },
        }
    }

    /// The build folders' part: measured now, on a thread, or not at all, as the setup says.
    fn builds(
        &mut self,
        queue: &Part<crate::doc::QueueView>,
        at_ms: u64,
        level: Option<crate::SpaceLevel>,
    ) -> Part<Shared<Builds>> {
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
        let roots = roots::roots(&self.setup.folder, queue, read);
        let home = self.setup.home.clone();
        let retention = self.slow.as_ref().and_then(|s| s.retention.clone());
        let storage = self.storage;
        let measure = move |at| {
            let mut builds = crate::builds::measure(&roots, at);
            builds.storage = storage
                .map(|read| Part::from_result(home.and_then(|path| read(&path, retention, level))));
            Part::Read(Shared::from(builds))
        };
        match self.setup.disk {
            Disk::Skip => {}
            Disk::Wait => {
                let measured = measure(at_ms);
                *lock(&self.builds) = Some(measured);
            }
            Disk::Background => {
                let slot = Arc::clone(&self.builds);
                let walking = Arc::clone(&self.walking);
                walking.store(true, Ordering::Release);
                let started = std::thread::Builder::new()
                    .name("fastgate-builds".into())
                    .spawn(move || {
                        let measured = measure(now_ms());
                        *lock(&slot) = Some(measured);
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
    fn measured(&self) -> Part<Shared<Builds>> {
        lock(&self.builds).clone().unwrap_or_else(|| Part::Unknown {
            why: BEING_MEASURED.into(),
        })
    }
}

#[cfg(test)]
mod tests;
