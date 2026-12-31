//! How a later process finds out whether a capture's commands still run.
use super::super::GRACE;
use crate::isolation::darwin::trail::{self, Trail};
use crate::producer::Home;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// How long the last commands of a killed fastgate get to end by themselves.
const ENDS: Duration = Duration::from_secs(10);

pub(super) struct Scope {
    /// Begun when somebody asks for the capture's record.
    trail: OnceLock<Result<Arc<Trail>, String>>,
    /// What each command may use, or 0.
    budget: AtomicU64,
}

impl Scope {
    pub(super) fn new() -> Self {
        Self {
            trail: OnceLock::new(),
            budget: AtomicU64::new(0),
        }
    }

    pub(super) fn home(&self) -> Home {
        let trail = self.trail.get().and_then(|trail| trail.as_ref().ok());
        let budget = Some(self.budget.load(Ordering::Acquire)).filter(|bytes| *bytes > 0);
        Home::noted(budget, GRACE, trail.cloned())
    }

    pub(super) fn cap(&self, bytes: u64) -> Result<(), String> {
        if bytes == 0 {
            return Err("empty recovery memory allowance".into());
        }
        self.budget.store(bytes, Ordering::Release);
        Ok(())
    }

    pub(super) fn record(&self, folder: &Path) -> Result<String, String> {
        let trail = self
            .trail
            .get_or_init(|| Trail::begin(folder).map(Arc::new));
        trail.as_ref().map_err(Clone::clone)?.record()
    }
}

pub(super) fn recover(record: &str) -> Result<(), String> {
    trail::gone(record, ENDS)
}
