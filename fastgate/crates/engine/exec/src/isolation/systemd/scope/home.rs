//! Where a run's targets go. A run has a slice for them alone, which stops them all at once. A run
//! that is its lease's own command needs none: the lease's slice already has swap off, ends with
//! the run, and is retired by the queue when the launcher dies. Its targets go directly in that
//! slice, so each run costs the user manager one unit less, and every name below is shorter.

use super::{RunSlice, Slice, launcher_scope, target_unit};
use crate::isolation::systemd::client;
use crate::isolation::systemd::lease::read_memory_limit;
use crate::isolation::systemd::scope_kills;
use crate::isolation::unit_name as name;
use fastgate_base::sync::lock;
use rustix::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Where a run's targets go.
#[derive(Clone, Debug)]
pub enum RunHome {
    /// A slice this run made, which holds nothing but its targets.
    Own(RunSlice),
    /// The slice of the run's lease, which holds this process too.
    Lease(LeaseHome),
}

impl RunHome {
    pub fn name(&self) -> &str {
        match self {
            Self::Own(slice) => &slice.name,
            Self::Lease(lease) => &lease.name,
        }
    }

    pub fn dir(&self) -> &Path {
        match self {
            Self::Own(slice) => &slice.dir,
            Self::Lease(lease) => &lease.dir,
        }
    }

    /// The slice of the run's `index`th target or step.
    pub fn target(&self, index: usize) -> Slice {
        self.child(&index.to_string())
    }

    /// One part of a target, with a separate memory peak and scope names.
    pub fn part(&self, target: usize, part: usize) -> Slice {
        self.child(&format!("{target}p{part}"))
    }

    fn child(&self, suffix: &str) -> Slice {
        match self {
            Self::Own(slice) => slice.child(suffix),
            Self::Lease(lease) => lease.child(suffix),
        }
    }

    /// The slices that hold every process this run started in a slice, and none of its own.
    pub(crate) fn slices(&self) -> Vec<RunSlice> {
        match self {
            Self::Own(slice) => vec![slice.clone()],
            Self::Lease(lease) => lock(&lease.made).clone(),
        }
    }

    /// Stops what the run started and waits until it has retired.
    pub fn stop(&self) -> Result<(), String> {
        self.stop_until(client::default_deadline())
    }

    pub fn stop_until(&self, deadline: Instant) -> Result<(), String> {
        match self {
            Self::Own(slice) => slice.stop_until(deadline),
            Self::Lease(lease) => lease.stop_until(deadline),
        }
    }
}

/// The target slices a run made in its lease's slice and has not retired.
pub(super) type Made = Arc<Mutex<Vec<RunSlice>>>;

/// The lease's slice as the home of the targets of the run that is its command.
#[derive(Clone, Debug)]
pub struct LeaseHome {
    run: String,
    name: String,
    dir: PathBuf,
    pin: Arc<OwnedFd>,
    /// The launcher's scope. Each target's slice is bound to it, so systemd stops the targets when
    /// the launcher and this process die together.
    launcher: String,
    made: Made,
}

impl LeaseHome {
    /// The lease's slice at `dir` for run `run`, when this process is in the scope of that lease's
    /// launcher and the slice has swap off. This process keeps the slice's cgroup in place, so the
    /// folder is the lease's as long as it runs.
    pub fn of(run: &str, dir: &Path) -> Option<Self> {
        let launcher = launcher_scope(Some(dir))?;
        if read_memory_limit(dir, "memory.swap.max") != Ok(0) {
            return None;
        }
        Some(Self {
            run: run.to_owned(),
            name: dir.file_name()?.to_str()?.to_owned(),
            dir: dir.to_owned(),
            pin: Arc::new(scope_kills::pin(dir).ok()?),
            launcher,
            made: Made::default(),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn child(&self, suffix: &str) -> Slice {
        let logical = format!("{}/{suffix}", self.run);
        let mut slice = Slice::new(
            target_in_lease(&self.name, &self.run, suffix),
            &self.dir,
            logical,
            Some(Arc::clone(&self.pin)),
        );
        slice.launcher = Some(self.launcher.clone());
        slice.made = Some(Arc::clone(&self.made));
        slice
    }

    /// Stops every target slice that is left, all at once, because each stop waits for the manager.
    fn stop_until(&self, deadline: Instant) -> Result<(), String> {
        let left = lock(&self.made).clone();
        let stopped: Vec<_> = std::thread::scope(|scope| {
            let stops: Vec<_> = left
                .iter()
                .map(|slice| {
                    let stop = move || slice.stop_until(deadline);
                    std::thread::Builder::new()
                        .spawn_scoped(scope, stop)
                        .map_err(|_| slice)
                })
                .collect();
            stops
                .into_iter()
                .map(|stop| match stop {
                    Ok(stop) => stop
                        .join()
                        .unwrap_or_else(|_| Err("a target slice's stop did not finish".into())),
                    // The machine starts no more threads.
                    Err(slice) => slice.stop_until(deadline),
                })
                .collect()
        });
        let mut faults = Vec::new();
        for (slice, stopped) in left.iter().zip(stopped) {
            match stopped {
                Ok(()) => forget(&self.made, &slice.name),
                Err(why) => faults.push(why),
            }
        }
        if faults.is_empty() {
            return Ok(());
        }
        Err(faults.join("; "))
    }
}

pub(super) fn forget(made: &Made, name: &str) {
    lock(made).retain(|slice| slice.name != name);
}

/// The slice of one target of run `run` in the lease's slice `lease`. Several runs can be in one
/// lease, so the run is part of the name.
pub(super) fn target_in_lease(lease: &str, run: &str, suffix: &str) -> String {
    name::slice_unit(
        Some(lease),
        &name::component('t', &format!("{run}/{suffix}")),
    )
}

/// Where the slice of target `suffix` of run `run` is when the run is in the lease at `lease`: in
/// a slice of the run's own, or directly in the lease's.
pub(super) fn target_dirs(lease: &Path, run: &str, suffix: &str) -> Option<[PathBuf; 2]> {
    let parent = lease.file_name()?.to_str()?;
    let own = name::slice_unit(Some(parent), &name::component('r', run));
    Some([
        lease.join(target_in_lease(parent, run, suffix)),
        lease.join(&own).join(target_unit(&own, suffix)),
    ])
}
