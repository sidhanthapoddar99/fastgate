//! Sizing a request from what the queue holds: a fixture's cold estimate on a fixed machine, and
//! the cycle that sizes a request from its workload's measured runs.

use crate::history::WorkloadHistory;
use crate::store::Store;
use fastgate_schedule::request::Request;

#[cfg(target_os = "linux")]
impl crate::Queue {
    /// Private fixtures can give their small workload a cold estimate of their own: on a fixed
    /// machine, `setting` names an environment variable that holds the estimate in MiB, at least
    /// 256. Anywhere else, and for any other value, the estimate is `default`.
    pub fn fixture_memory(&self, setting: &str, default: u64) -> u64 {
        if !matches!(self.probe, crate::Probe::Fixed(_)) {
            return default;
        }
        std::env::var(setting)
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .and_then(|mib| mib.checked_mul(1 << 20))
            .filter(|bytes| *bytes >= 256 << 20)
            .unwrap_or(default)
    }
}

impl Store {
    /// Reads the measured runs of the workload `key` in `request`'s project and class and, once
    /// there is one, sizes `request` from their estimate. The caller records the run's pass in the
    /// history it gets back.
    pub fn workload_for(
        &self,
        request: &mut Request,
        key: &str,
    ) -> fastgate_diag::Result<WorkloadHistory> {
        let history = self.workload_history(&request.project, key, request.class)?;
        if let Some(estimate) = history.estimate() {
            estimate.apply(request, 0);
        }
        Ok(history)
    }
}
