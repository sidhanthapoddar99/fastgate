use fastgate_exec::process::writes::{Reading, Usage, Window, Worker};
use std::path::Path;

const INCOMPLETE: &str = "the complete producer tree could not be accounted for";

impl super::Launcher {
    /// A worker judges one target at a time. Parallel targets and parts each
    /// have their own process. Native cases run outside the target slice,
    /// but this process reaps their supervisors and the build launchers.
    pub(crate) fn target_writes(
        &self,
        before: Option<Worker>,
        retired: bool,
    ) -> Result<Usage, &'static str> {
        if !self.scoped() {
            return self.writes();
        }
        if !retired {
            return Err(INCOMPLETE);
        }
        let work = self.work.activity();
        let charges = fastgate_base::sync::lock(&self.charges);
        // A build can finish long before its dirty files reach io.stat.
        if work.cases_started != 0 || work.builds_started != 0 || charges.cgroup_bytes.is_none() {
            charges.worker(before, work.cases_started != 0)
        } else {
            charges.usage()
        }
    }
}

/// Reads a target while its cgroup is still held by the launcher. If it was replaced
/// between producers, the waited-tree counter still covers every producer.
pub(super) struct Charges {
    waited: Window,
    cgroup_before: Option<Reading>,
    cgroup_bytes: Option<u64>,
    started: bool,
    pending: bool,
    complete: bool,
}

impl Charges {
    pub(super) fn new() -> Self {
        Self {
            waited: Window::open(),
            cgroup_before: None,
            cgroup_bytes: None,
            started: false,
            pending: false,
            complete: true,
        }
    }

    pub(super) fn starting(&mut self, slice: Option<&Path>) {
        if !self.started {
            self.cgroup_before = slice.and_then(read);
        }
        self.started = true;
        self.pending = true;
    }

    pub(super) fn retired(&mut self, slice: Option<&Path>, complete: bool) {
        self.complete &= complete;
        if self.pending {
            self.pending = false;
            self.cgroup_bytes = self
                .cgroup_before
                .zip(slice.and_then(read))
                .and_then(|(before, after)| after.since(before));
        }
    }

    /// The waited-tree window, which tells a retirement whether it is the only waiter.
    pub(super) fn window(&self) -> &Window {
        &self.waited
    }

    fn validate(&self, native: bool) -> Result<(), &'static str> {
        if !self.started && !native {
            return Err("no workload started");
        }
        if !self.complete || self.pending {
            return Err(INCOMPLETE);
        }
        Ok(())
    }

    fn worker(&self, before: Option<Worker>, native: bool) -> Result<Usage, &'static str> {
        self.validate(native)?;
        let bytes = before
            .and_then(|start| Worker::read()?.since(start))
            .ok_or("the worker's write counters were unreadable, went backwards or had a negative balance")?;
        Ok(Usage {
            bytes,
            source: "proc/self/io",
        })
    }

    pub(super) fn usage(&self) -> Result<Usage, &'static str> {
        self.validate(false)?;
        if let Some(bytes) = self.cgroup_bytes {
            return Ok(Usage {
                bytes,
                source: "io.stat",
            });
        }
        Ok(Usage {
            bytes: self.waited.bytes()?,
            source: "getrusage",
        })
    }
}

fn read(slice: &Path) -> Option<Reading> {
    Reading::of_cgroup(slice)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::fs::write;

    #[test]
    fn one_worker_keeps_the_total_when_a_nested_launcher_has_no_io_stat() {
        if crate::test_process::reran() {
            return;
        }
        let before = Worker::read();
        let mut charges = Charges::new();
        charges.starting(None);
        drop(Window::open());
        assert!(charges.worker(before, false).is_err(), "still running");
        charges.retired(None, true);
        assert!(charges.usage().is_err(), "cannot divide the writes");
        assert!(charges.worker(None, false).is_err());
        assert_eq!(
            charges.worker(before, false),
            Ok(Usage {
                bytes: 0,
                source: "proc/self/io",
            })
        );
        charges.retired(None, false);
        assert!(
            charges.worker(before, false).is_err(),
            "incomplete retirement"
        );
    }

    #[test]
    fn a_complete_slice_delta_wins_and_a_partial_tree_is_unknown() {
        let dir = tempfile::tempdir().expect("fixture");
        let file = dir.path().join("io.stat");
        write(&file, "259:1 rbytes=32 wbytes=512\n").expect("before");
        let mut charges = Charges::new();
        charges.starting(Some(dir.path()));
        assert!(charges.usage().is_err());
        write(&file, "259:1 rbytes=8192 wbytes=4608\n").expect("after");
        charges.retired(Some(dir.path()), true);
        assert_eq!(
            charges.usage(),
            Ok(Usage {
                bytes: 4096,
                source: "io.stat",
            })
        );
        charges.retired(Some(dir.path()), false);
        assert!(charges.usage().is_err());
    }
}
