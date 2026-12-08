//! Operations on a target's cgroup, resolved only beneath the verified parent slice.

use super::{RunSlice, Slice, SliceClaim, StartFailure};
use crate::cgroup;
use crate::deadline::MonotonicDeadline;
use rustix::fd::OwnedFd;
use rustix::io::Errno;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

const PROBE_LIMIT: Duration = Duration::from_secs(2);

impl Slice {
    /// One independent case below this target's verified slice and inherited limits.
    pub fn case(&self, index: usize, deadline: Instant) -> Result<Self, String> {
        self.prepare(Some(deadline))?;
        match self.activation.get() {
            Some(Ok(target)) => Ok(target.target(index)),
            _ => Err("the target's case slice has no verified parent".into()),
        }
    }

    /// The slice's cgroup folder, once a child has made it.
    pub fn locate(&self) -> Option<&Path> {
        let deadline = Instant::now() + PROBE_LIMIT;
        let parent = cgroup::parent_of(&self.dir).ok()?.to_path_buf();
        self.with_group(deadline, move |group| {
            Ok(group.is_some_and(|pin| !cgroup::unlinked(&pin, &parent)))
        })
        .is_ok_and(|found| found)
        .then_some(self.dir.as_path())
    }

    /// The most memory the slice's processes held at once, in bytes.
    pub fn peak_bytes(&self) -> Option<u64> {
        self.counter("memory.peak", Instant::now() + PROBE_LIMIT)
            .ok()
            .flatten()
    }

    /// Whether the pinned slice is empty or has already been collected.
    pub fn retired(&self) -> Result<bool, String> {
        self.retired_until(Instant::now() + PROBE_LIMIT)
            .map_err(|why| why.to_string())
    }

    pub(crate) fn retired_until(&self, deadline: Instant) -> io::Result<bool> {
        if let Some(Err(why)) = self.retirement.get() {
            return Err(io::Error::other(why.clone()));
        }
        Ok(self.counter("pids.current", deadline)?.unwrap_or(0) == 0)
    }

    /// Kills every process in the slice, with a finite wait when no retirement deadline applies.
    pub fn kill(&self) -> bool {
        self.kill_until(Instant::now() + PROBE_LIMIT)
            .unwrap_or(false)
    }

    /// Explicitly create the target slice while its first producer is still gated. A wrapper
    /// may put sibling scopes in it, so the target slice itself needs an invocation.
    pub fn prepare(&self, deadline: Option<Instant>) -> Result<(), String> {
        self.activation
            .get_or_init(|| {
                if self.parent.is_none() {
                    return Err("the run has no verified cgroup ownership".into());
                }
                let target = RunSlice {
                    name: self.name.clone(),
                    dir: self.dir.clone(),
                    claim: SliceClaim::new(&self.name, Some(&self.logical))?,
                    pin: None,
                };
                target
                    .activate(
                        deadline.unwrap_or_else(crate::client::default_deadline),
                        |_| Ok(()),
                    )
                    .map_err(|failure| match failure {
                        StartFailure::Unsubmitted(why)
                        | StartFailure::Retired(why)
                        | StartFailure::Uncertain(why) => why,
                    })
            })
            .as_ref()
            .map(|_| ())
            .map_err(String::clone)
    }

    pub(crate) fn kill_until(&self, deadline: Instant) -> io::Result<bool> {
        let Some(Ok(target)) = self.activation.get() else {
            return Err(io::Error::other(
                "the target has no verified systemd invocation",
            ));
        };
        self.retirement
            .get_or_init(|| self.retire_target(target, deadline))
            .as_ref()
            .map(|_| true)
            .map_err(|why| io::Error::other(why.clone()))
    }

    fn retire_target(&self, target: &RunSlice, deadline: Instant) -> Result<(), String> {
        let parent = cgroup::parent_of(&self.dir)
            .map_err(|e| e.to_string())?
            .to_path_buf();
        let gone = self
            .with_group(deadline, move |pin| {
                Ok(pin.is_some_and(|pin| cgroup::unlinked(&pin, &parent)))
            })
            .map_err(|e| e.to_string())?;
        if gone {
            return Ok(());
        }
        super::retire_invocation(
            target.claim.invocation().expect("bound target invocation"),
            deadline,
        )
        .map(|_| ())
        .map_err(|error| error.to_string())
    }

    /// The CPU time the slice's processes have used, `usage_usec` in its `cpu.stat`, in
    /// microseconds. `None` while the slice has no cgroup: before its first child, or once the
    /// cgroup was collected.
    pub fn cpu_usec(&self) -> io::Result<Option<u64>> {
        self.read("cpu.stat", Instant::now() + PROBE_LIMIT, |text| {
            text.lines()
                .find_map(|line| line.strip_prefix("usage_usec "))
                .ok_or_else(|| "no `usage_usec` line".to_owned())?
                .trim()
                .parse()
                .map_err(|e| format!("{e}"))
        })
    }

    fn counter(&self, key: &'static str, deadline: Instant) -> io::Result<Option<u64>> {
        self.read(key, deadline, |text| {
            text.trim().parse().map_err(|e| format!("{e}"))
        })
    }

    /// One file of the slice's cgroup, parsed by `parse`. `None` while the cgroup does not exist.
    fn read<T: Send + 'static>(
        &self,
        key: &'static str,
        deadline: Instant,
        parse: fn(&str) -> Result<T, String>,
    ) -> io::Result<Option<T>> {
        let cutoff = MonotonicDeadline::from_instant(deadline)
            .ok_or_else(|| io::Error::other("the counter deadline is too large"))?;
        let parent = cgroup::parent_of(&self.dir)?.to_path_buf();
        self.with_group(deadline, move |group| {
            let Some(group) = group else { return Ok(None) };
            if cgroup::unlinked(&group, &parent) {
                return Ok(None);
            }
            cgroup::retirement_file(&group, &parent, key, cutoff)?
                .map(|text| parse(&text).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e)))
                .transpose()
        })
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", self.dir.join(key).display())))
    }

    fn with_group<T: Send + 'static>(
        &self,
        deadline: Instant,
        work: impl FnOnce(Option<OwnedFd>) -> io::Result<T> + Send + 'static,
    ) -> io::Result<T> {
        if let Some(Ok(target)) = self.activation.get() {
            let pin = Arc::clone(target.pin.as_ref().expect("bound target slice"));
            return cgroup::within(deadline, move || work(Some(pin.try_clone()?)));
        }
        let parent = self
            .parent
            .as_ref()
            .map(Arc::clone)
            .ok_or_else(|| io::Error::other("the run has no verified cgroup ownership"))?;
        let name = self.name.clone();
        // The parent slice's own parent backs the proof that the parent slice is gone.
        let above = cgroup::parent_of(cgroup::parent_of(&self.dir)?)?.to_path_buf();
        cgroup::within(deadline, move || work(child(&parent, &above, &name)?))
    }
}

fn child(parent: &OwnedFd, above: &Path, name: &str) -> io::Result<Option<OwnedFd>> {
    match cgroup::child(parent, name) {
        Ok(group) => Ok(Some(group)),
        Err(Errno::NOENT) => Ok(None),
        Err(Errno::NODEV) if cgroup::unlinked(parent, above) => Ok(None),
        Err(e) => Err(e.into()),
    }
}
