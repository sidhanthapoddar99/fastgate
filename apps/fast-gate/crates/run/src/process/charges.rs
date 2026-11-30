use fast_gate_process::process::writes::{Reading, Usage, Window};
use std::path::Path;

/// Reads a target while its cgroup is still held by the launcher. If it was replaced
/// between producers, the waited-tree counter still covers every producer.
pub(super) struct Charges {
    waited: Window,
    cgroup_before: Option<Reading>,
    cgroup_bytes: Option<u64>,
    started: bool,
    pending: bool,
    complete: bool,
    cgroup_only: bool,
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
            cgroup_only: false,
        }
    }

    pub(super) fn require_cgroup(&mut self) {
        self.cgroup_only = true;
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

    pub(super) fn if_exclusive<T>(&self, work: impl FnOnce() -> T) -> Option<T> {
        self.waited.if_exclusive(work)
    }

    pub(super) fn usage(&self) -> Result<Usage, &'static str> {
        if !self.started {
            return Err("no workload started");
        }
        if !self.complete || self.pending {
            return Err("the complete producer tree could not be accounted for");
        }
        if let Some(bytes) = self.cgroup_bytes {
            return Ok(Usage {
                bytes,
                source: "io.stat",
            });
        }
        if self.cgroup_only {
            return Err(
                "an input audit can reap helper processes outside the waited-child accounting window",
            );
        }
        Ok(Usage {
            bytes: self.waited.bytes()?,
            source: "getrusage",
        })
    }
}

fn read(slice: &Path) -> Option<Reading> {
    Reading::read(&slice.join("io.stat"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::write;

    #[test]
    fn auditing_requires_cgroup_evidence_to_attribute_writes() {
        let mut charges = Charges::new();
        charges.require_cgroup();
        charges.starting(None);
        charges.retired(None, true);
        assert!(
            charges
                .usage()
                .expect_err("no measured scope")
                .contains("input audit")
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
