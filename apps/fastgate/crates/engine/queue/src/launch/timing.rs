use fastgate_base::deadline::MonotonicDeadline;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// The launcher's observation of the time spent in the payload, before cleaning up its tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PayloadTiming {
    released: MonotonicDeadline,
    exited: MonotonicDeadline,
}

impl PayloadTiming {
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(super) fn new(released: MonotonicDeadline, exited: MonotonicDeadline) -> Self {
        Self { released, exited }
    }

    pub fn elapsed(self) -> Duration {
        self.exited.stamp().saturating_sub(self.released.stamp())
    }

    pub fn exited_before(self, cutoff: MonotonicDeadline) -> bool {
        self.exited < cutoff
    }

    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(super) fn ordered(self) -> bool {
        self.released <= self.exited
    }
}
