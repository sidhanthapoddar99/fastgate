//! One enabled watcher per user, with one admitted job at a time.

use super::{admission, fault, watch::Watcher, work};
use crate::{
    commands::queue,
    frame::spec::{Failure, Outcome},
};
use fastgate_git::Repo;
use fastgate_home::{Area, Home, flock::FileLock};
use fastgate_queue::{Queue, Store, launch::Interrupt};
use fastgate_status::insights::speculation::Telemetry;
use rustix::fs::{CWD, Mode, OFlags, openat};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const SINGLETON: &str = "pregate.lock";
const IDLE_TICK: Duration = Duration::from_millis(100);
const SETTINGS_TICK: Duration = Duration::from_secs(2);

pub(super) fn serve() -> Result<Outcome, Failure> {
    let located = fastgate_home::locate()?;
    let settings = fastgate_config::load_global(&located.path)?.global.pregate;
    if !settings.enabled || settings.checkouts.is_empty() {
        return Ok(service_state(false, false));
    }
    let home = Home::open(&located)?;
    let (queue, _) = queue::open_for(&home)?;
    if !queue.speculative_supported()? {
        return Ok(service_state(true, false));
    }
    let Some(_singleton) = singleton(queue.store.shared_root(), true).map_err(service_error)?
    else {
        return Ok(service_state(true, true));
    };
    let interrupt = Interrupt::catch().map_err(service_error)?;
    queue.prepare_speculative()?;
    let mut telemetry = Telemetry::bind(&home).ok();
    let result = Service {
        home,
        queue,
        interrupt,
        telemetry: telemetry.as_mut(),
        watched: BTreeMap::new(),
    }
    .watch();
    if let Some(mut telemetry) = telemetry {
        let _ = telemetry.flush();
    }
    result?;
    Ok(service_state(true, false))
}

pub(super) fn status() -> Result<Outcome, Failure> {
    let located = fastgate_home::locate()?;
    let settings = fastgate_config::load_global(&located.path)?.global.pregate;
    let store = Store::existing(&Area::Queue.path(&located.path))?;
    let mut running = false;
    if let Some(store) = store {
        let root = store.shared_root();
        running = root.join(SINGLETON).is_file()
            && singleton(root, false).map_err(service_error)?.is_none();
    }
    Ok(service_state(
        settings.enabled && !settings.checkouts.is_empty(),
        running,
    ))
}

fn service_state(enabled: bool, running: bool) -> Outcome {
    Outcome::new()
        .field("enabled", enabled)
        .field("running", running)
        .text(if running {
            "Idle pre-gating is running."
        } else if enabled {
            "Idle pre-gating is enabled and stopped."
        } else {
            "Idle pre-gating is disabled."
        })
}

fn singleton(root: &Path, create: bool) -> io::Result<Option<FileLock>> {
    let path = root.join(SINGLETON);
    let flags = OFlags::RDWR
        | OFlags::NOFOLLOW
        | OFlags::NONBLOCK
        | OFlags::CLOEXEC
        | if create {
            OFlags::CREATE
        } else {
            OFlags::empty()
        };
    let fd = match openat(CWD, &path, flags, Mode::RUSR | Mode::WUSR) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::NOENT) if !create => return Ok(None),
        Err(why) => return Err(why.into()),
    };
    let file = File::from(fd);
    if !file.metadata()?.is_file() {
        return Err(io::Error::other(
            "the idle service lock is not a regular file",
        ));
    }
    match FileLock::try_exclusive(file) {
        Ok(lock) => Ok(Some(lock)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(why)) => Err(why),
    }
}

struct Service<'a> {
    home: Home,
    queue: Queue,
    interrupt: Interrupt,
    telemetry: Option<&'a mut Telemetry>,
    watched: BTreeMap<PathBuf, Watched>,
}

impl Service<'_> {
    fn watch(&mut self) -> Result<(), Failure> {
        let mut settings_due = Instant::now();
        let mut checkout_after = None;
        while !self.interrupt.requested() {
            let now = Instant::now();
            if now >= settings_due {
                if !self.refresh()? {
                    break;
                }
                settings_due = now + SETTINGS_TICK;
            }
            if let Some(telemetry) = &mut self.telemetry {
                let _ = telemetry.tick();
            }
            if self.queue.speculative_idle()? {
                checkout_after = self.dispatch_after(checkout_after.as_deref());
            }
            std::thread::sleep(IDLE_TICK);
        }
        Ok(())
    }

    fn dispatch_after(&mut self, after: Option<&Path>) -> Option<PathBuf> {
        for later in [true, false] {
            for (root, watched) in &mut self.watched {
                if after.is_none_or(|cursor| root.as_path() > cursor) == later
                    && watched.dispatch(
                        root,
                        &self.queue,
                        &self.interrupt,
                        self.telemetry.as_deref_mut(),
                    )
                {
                    return Some(root.clone());
                }
            }
        }
        None
    }

    fn refresh(&mut self) -> Result<bool, Failure> {
        let settings = fastgate_config::load_global(self.home.root())?
            .global
            .pregate;
        if !settings.enabled || !self.queue.speculative_supported()? {
            return Ok(false);
        }
        let allowed = settings
            .checkouts
            .iter()
            .filter_map(|root| root.canonicalize().ok())
            .collect::<std::collections::BTreeSet<_>>();
        self.watched.retain(|root, _| allowed.contains(root));
        for root in allowed {
            self.watched
                .entry(root.clone())
                .or_insert_with(|| Watched::new(&root));
        }
        Ok(!self.watched.is_empty())
    }
}

struct Watched {
    retry_at: Instant,
    inventory: Option<Inventory>,
}

struct Inventory {
    repo: Repo,
    index: Option<IndexStamp>,
    watcher: Watcher,
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct IndexStamp {
    device: u64,
    inode: u64,
    ctime: (i64, i64),
    modified: (i64, i64),
}

impl Inventory {
    fn open(root: &Path) -> Result<Self, Failure> {
        let repo = Repo::open(root)?;
        if repo.top != root || !root.join(fastgate_config::PROJECT_FILE).is_file() {
            return Err(fault("the enabled path must be a checkout with fastgate.toml").into());
        }
        let index = index_stamp(&repo).map_err(service_error)?;
        let watcher = Watcher::new(root, repo.tracked()?).map_err(service_error)?;
        Ok(Self {
            repo,
            index,
            watcher,
        })
    }

    fn refresh(&mut self, now: Instant) -> Result<(), Failure> {
        let index = index_stamp(&self.repo).map_err(service_error)?;
        if index != self.index {
            self.watcher
                .refresh(self.repo.tracked()?, now)
                .map_err(service_error)?;
            self.index = index;
        }
        Ok(())
    }
}

fn index_stamp(repo: &Repo) -> io::Result<Option<IndexStamp>> {
    match fs::symlink_metadata(repo.git_dir.join("index")) {
        Ok(stat) if stat.is_file() => Ok(Some(IndexStamp {
            device: stat.dev(),
            inode: stat.ino(),
            ctime: (stat.ctime(), stat.ctime_nsec()),
            modified: (stat.mtime(), stat.mtime_nsec()),
        })),
        Ok(_) => Err(io::Error::other("the checkout index is not a regular file")),
        Err(why) if why.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(why) => Err(why),
    }
}

impl Watched {
    fn new(root: &Path) -> Self {
        Self {
            retry_at: Instant::now(),
            inventory: Inventory::open(root).ok(),
        }
    }

    fn dispatch(
        &mut self,
        root: &Path,
        queue: &Queue,
        interrupt: &Interrupt,
        mut telemetry: Option<&mut Telemetry>,
    ) -> bool {
        let now = Instant::now();
        if now < self.retry_at || interrupt.requested() {
            return false;
        }
        let Some(inventory) = &mut self.inventory else {
            self.inventory = Inventory::open(root).ok();
            self.retry_at = now + SETTINGS_TICK;
            return false;
        };
        if inventory.refresh(now).is_err() {
            self.retry_at = now + SETTINGS_TICK;
            return false;
        }
        let Ok(Some(edits)) = inventory.watcher.ready(now) else {
            return false;
        };
        let completed = work::plan(root, &edits.paths).is_ok_and(|(loaded, project, jobs)| {
            jobs.iter().all(|job| {
                inventory
                    .watcher
                    .current(&edits, Instant::now())
                    .unwrap_or(false)
                    && admission::run(
                        queue,
                        interrupt,
                        &loaded,
                        &project,
                        job,
                        &mut inventory.watcher,
                        &edits,
                        telemetry.as_deref_mut(),
                    )
                    .unwrap_or(false)
            })
        });
        if completed {
            inventory.watcher.acknowledge(&edits);
        } else {
            self.retry_at = Instant::now() + SETTINGS_TICK;
        }
        true
    }
}

fn service_error(why: io::Error) -> Failure {
    fault(format!(
        "the idle service could not observe its state ({why})"
    ))
    .into()
}
