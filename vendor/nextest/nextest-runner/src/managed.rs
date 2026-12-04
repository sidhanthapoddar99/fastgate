//! Case capture inside the native runner's one guarded target scope.

mod active;
mod capacity;

use active::Active;
use capacity::{Capacity, Running};
use fastgate_process::process::capture::{
    ByteBudget, CASE_LEASE_ENV, CaseGroups, Failed, RawOutput, capture_case,
};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Shares the capture deadline and output allowance among scheduler tasks.
#[derive(Clone)]
pub struct Managed {
    deadline: Instant,
    case_cap: Duration,
    bytes: ByteBudget,
    active: Arc<Active>,
    lease: Option<Arc<str>>,
    groups: Arc<CaseGroups>,
    capacity: Option<Capacity>,
}

impl Managed {
    pub fn new(
        deadline: Instant,
        case_cap: Duration,
        bytes: usize,
        lease: Option<String>,
        groups: CaseGroups,
    ) -> Self {
        Self {
            deadline,
            case_cap,
            bytes: ByteBudget::new(bytes),
            active: Arc::default(),
            lease: lease.map(Arc::from),
            groups: Arc::new(groups),
            capacity: None,
        }
    }

    pub fn deadline(&self) -> Instant {
        self.deadline
    }

    /// A smaller initial case budget backed by a read-only source of released gate capacity.
    pub fn with_case_capacity(
        mut self,
        initial: u32,
        maximum: u32,
        read: impl Fn() -> Option<u32> + Send + Sync + 'static,
    ) -> Self {
        self.capacity = Some(Capacity::new(initial, maximum, read));
        self
    }

    pub(crate) fn case_capacity(&self) -> Option<Running> {
        self.capacity.as_ref().map(Capacity::start)
    }

    /// Close admission and wait for each capture task to release its child.
    pub fn close(&self, grace: Duration) -> Result<(), Failed> {
        self.active.close(grace)
    }

    pub(crate) async fn run(
        &self,
        mut command: Command,
        settings_cap: Option<Duration>,
        leak_grace: Option<Duration>,
    ) -> Result<RawOutput, Failed> {
        let limit = self.case_cap.min(settings_cap.unwrap_or(self.case_cap));
        let deadline = Instant::now()
            .checked_add(limit)
            .unwrap_or(self.deadline)
            .min(self.deadline);
        if let Some(lease) = &self.lease {
            command.env(CASE_LEASE_ENV, lease.as_ref());
        }
        let bytes = self.bytes.clone();
        let active = Arc::clone(&self.active);
        let groups = Arc::clone(&self.groups);
        tokio::task::spawn_blocking(move || {
            let _claim = active.enter()?;
            let Some(grace) = leak_grace else {
                // Discovery runs in the guarded target before any test is scheduled.
                return capture_case(command, deadline, Duration::from_secs(2), bytes);
            };
            let outcome = groups.capture(command, deadline, grace, bytes);
            if matches!(outcome, Err(Failed::Incomplete(_))) {
                active.refuse();
            }
            outcome
        })
        .await
        .unwrap_or_else(|err| {
            Err(Failed::Incomplete(format!(
                "the capture worker stopped: {err}"
            )))
        })
    }
}
