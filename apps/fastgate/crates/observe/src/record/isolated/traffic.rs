//! Numeric measurements from a retired isolated decoder.

use std::sync::{Arc, OnceLock};

/// Numeric receipt for one optional narrow trace. It carries no transcript or input paths.
#[derive(Clone, Copy, Debug, serde::Deserialize, serde::Serialize)]
pub struct TraceTraffic {
    pub bytes: u64,
    pub consumed: u64,
    pub parse_wall_ns: u64,
    pub parse_cpu_ns: u64,
    pub drain_wall_ns: u64,
    pub eof: bool,
}

#[derive(Clone, Default)]
pub struct TraceTrafficReceipt(Arc<OnceLock<TraceTraffic>>);

impl TraceTrafficReceipt {
    pub fn read(&self) -> Option<TraceTraffic> {
        self.0.get().copied()
    }

    pub(super) fn record(&self, traffic: TraceTraffic) {
        let _ = self.0.set(traffic);
    }
}
