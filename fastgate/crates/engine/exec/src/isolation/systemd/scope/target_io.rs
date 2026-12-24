//! Operations on a target's cgroup, resolved only beneath the verified parent slice.

use super::claim::events::emptied;
use super::retire_unit::stop_runner;
use super::{RunSlice, Slice, SliceClaim, StartFailure, invocation_path};
use crate::isolation::systemd::cgroup::{self, unlink::answer_by};
use crate::isolation::systemd::scope_kills;
use crate::process::placing::{PLACEMENT, placing};
use fastgate_base::deadline::MonotonicDeadline;
use fastgate_base::kernel_files;
use rustix::fd::OwnedFd;
use rustix::io::Errno;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(super) const PROBE_LIMIT: Duration = Duration::from_secs(2);

impl Slice {
    /// One independent case below this target's verified slice and inherited limits. `deadline` can be
    /// the target's own, so systemd gets the time of [`placing`] at most to make the slice.
    pub fn case(&self, index: usize, deadline: Instant) -> Result<Self, String> {
        placing(|most| self.prepare(most.min(deadline)))?;
        match self.activation.get() {
            Some(Ok(target)) => Ok(target.target(index)),
            _ => Err("the target's case slice has no verified parent".into()),
        }
    }

    /// Holds the evidence of the gated command directly below this verified target.
    pub(crate) fn command_kills(
        &self,
        scope: &Path,
        pid: u32,
        deadline: Option<Instant>,
    ) -> Result<scope_kills::ScopeKills, String> {
        if scope.parent() != Some(self.dir()) || scope.extension().is_none_or(|ext| ext != "scope")
        {
            return Err("the command is not in a direct scope of its target".into());
        }
        let pin = self
            .activation
            .get()
            .and_then(|state| state.as_ref().ok())
            .and_then(|slice| slice.pin.as_ref())
            .ok_or("the target has no verified systemd invocation")?;
        let end = deadline.unwrap_or_else(crate::isolation::systemd::client::default_deadline);
        fastgate_base::bounded_io::within(Some(end), || {
            scope_kills::ScopeKills::command(scope, Arc::clone(pin), pid)
        })
    }

    /// The slice's cgroup folder, once a child has made it.
    pub fn locate(&self) -> Option<&Path> {
        let deadline = Instant::now() + PROBE_LIMIT;
        self.with_group(deadline, |group| {
            Ok(match group {
                Some(pin) => !cgroup::unlinked(&pin)?,
                None => false,
            })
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

    /// The memory the slice's processes hold now, in bytes, page cache included as in the peak.
    /// `None` too while the slice has no cgroup.
    pub fn memory_bytes(&self) -> Option<u64> {
        self.counter("memory.current", Instant::now() + PROBE_LIMIT)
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
        self.kill_until(Instant::now() + PLACEMENT).unwrap_or(false)
    }

    /// Explicitly create the target slice while its first producer is still gated. A wrapper
    /// may put sibling scopes in it, so the target slice itself needs an invocation.
    pub(super) fn prepare(&self, deadline: Instant) -> Result<(), String> {
        self.not_retired()?;
        self.activation
            .get_or_init(|| {
                if self.parent.is_none() {
                    return Err("the run has no verified cgroup ownership".into());
                }
                let target = RunSlice {
                    name: self.name.clone(),
                    dir: self.dir.clone(),
                    claim: SliceClaim::new(&self.name, &self.logical)?,
                    bind_scope: self.launcher.clone(),
                    pin: None,
                };
                let target =
                    target
                        .activate(deadline, |_| Ok(()))
                        .map_err(|failure| match failure {
                            StartFailure::Unsubmitted(why)
                            | StartFailure::Retired(why)
                            | StartFailure::Uncertain(why) => why,
                        })?;
                // Before the first producer's gate opens, so a stop knows every slice with work.
                if let Some(made) = &self.made {
                    made.add(target.clone(), Instant::now() + PROBE_LIMIT);
                }
                Ok(target)
            })
            .as_ref()
            .map(|_| ())
            .map_err(String::clone)
    }

    /// A slice that was stopped takes no more work: systemd would make another of its name, which
    /// no stop, no count and no bond to the launcher's scope covers.
    pub(super) fn not_retired(&self) -> Result<(), String> {
        match self.retirement.get() {
            Some(_) => Err(format!("{}'s slice was stopped already", self.logical)),
            None => Ok(()),
        }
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
        let gone = self
            .with_group(deadline, |pin| {
                Ok(match pin {
                    Some(pin) => cgroup::unlinked(&pin)?,
                    None => false,
                })
            })
            .map_err(|e| e.to_string())?;
        if gone {
            return Ok(());
        }
        let invocation = target.claim.invocation().expect("bound target invocation");
        let object = invocation_path::for_invocation(invocation)?;
        let pin = target.pin.as_ref().expect("bound target slice");
        // The kernel kills the processes and tells when they are gone. systemd only clears the unit,
        // which it can do later too, so a silent one is not waited for.
        let asked = deadline.min(Instant::now() + PROBE_LIMIT);
        let Err(failed) = stop_runner(&object, pin, answer_by(asked)) else {
            return Ok(());
        };
        emptied(pin, failed, deadline).map_err(|error| error.to_string())
    }

    /// The CPU time the slice's processes have used, `usage_usec` in its `cpu.stat`, in
    /// microseconds. `None` while the slice has no cgroup: before its first child, or once the
    /// cgroup was collected.
    pub fn cpu_usec(&self) -> io::Result<Option<u64>> {
        self.read(
            "cpu.stat",
            Instant::now() + PROBE_LIMIT,
            kernel_files::parse_cpu_usage_usec,
        )
    }

    fn counter(&self, key: &'static str, deadline: Instant) -> io::Result<Option<u64>> {
        self.read(key, deadline, kernel_files::parse_count)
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
        self.with_group(deadline, move |group| {
            let Some(group) = group else { return Ok(None) };
            if cgroup::unlinked(&group)? {
                return Ok(None);
            }
            cgroup::retirement_file(&group, key, cutoff)?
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
        cgroup::within(deadline, move || work(child(&parent, &name)?))
    }
}

fn child(parent: &OwnedFd, name: &str) -> io::Result<Option<OwnedFd>> {
    match cgroup::child(parent, name) {
        Ok(group) => Ok(Some(group)),
        Err(Errno::NOENT) => Ok(None),
        Err(Errno::NODEV) if cgroup::unlinked(parent)? => Ok(None),
        Err(e) => Err(e.into()),
    }
}
