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

type CaseCapture = dyn Fn(
        &CaseGroups,
        &str,
        Command,
        Instant,
        Duration,
        ByteBudget,
    ) -> Result<RawOutput, Failed>
    + Send
    + Sync;

/// Shares the capture deadline and output allowance among scheduler tasks.
#[derive(Clone)]
pub struct Managed {
    deadline: Instant,
    case_cap: Duration,
    bytes: ByteBudget,
    active: Arc<Active>,
    lease: Option<Arc<str>>,
    groups: Option<Arc<CaseGroups>>,
    case_capture: Option<Arc<CaseCapture>>,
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
        let mut managed = Self::for_discovery(deadline, case_cap, bytes, lease);
        managed.groups = Some(Arc::new(groups));
        managed
    }

    /// Prepare an inventory without allocating case cgroups in the recorded discovery process.
    pub fn for_discovery(
        deadline: Instant,
        case_cap: Duration,
        bytes: usize,
        lease: Option<String>,
    ) -> Self {
        Self {
            deadline,
            case_cap,
            bytes: ByteBudget::new(bytes),
            active: Arc::default(),
            lease: lease.map(Arc::from),
            groups: None,
            case_capture: None,
            capacity: None,
        }
    }

    pub fn deadline(&self) -> Instant {
        self.deadline
    }

    /// A capture adapter for real cases, after nextest has assembled the final command.
    pub fn with_case_capture(
        mut self,
        capture: impl Fn(
            &CaseGroups,
            &str,
            Command,
            Instant,
            Duration,
            ByteBudget,
        ) -> Result<RawOutput, Failed>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        self.case_capture = Some(Arc::new(capture));
        self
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
        command: Command,
        settings_cap: Option<Duration>,
        leak_grace: Option<Duration>,
    ) -> Result<RawOutput, Failed> {
        self.capture(command, settings_cap, leak_grace, None).await
    }

    pub(crate) async fn run_case(
        &self,
        id: String,
        command: Command,
        settings_cap: Option<Duration>,
        leak_grace: Duration,
    ) -> Result<RawOutput, Failed> {
        self.capture(command, settings_cap, Some(leak_grace), Some(id)).await
    }

    async fn capture(
        &self,
        mut command: Command,
        settings_cap: Option<Duration>,
        leak_grace: Option<Duration>,
        id: Option<String>,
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
        let groups = self.groups.clone();
        let capture = self.case_capture.clone();
        tokio::task::spawn_blocking(move || {
            let _claim = active.enter()?;
            let Some(grace) = leak_grace else {
                // Discovery runs in the guarded target before any test is scheduled.
                return capture_case(command, deadline, Duration::from_secs(2), bytes);
            };
            let groups = groups.ok_or_else(|| {
                Failed::Incomplete("case execution requires a guarded case cgroup".into())
            })?;
            let result = match (capture, id) {
                (Some(capture), Some(id)) => capture(&groups, &id, command, deadline, grace, bytes),
                _ => groups.capture(command, deadline, grace, bytes),
            };
            if matches!(result, Err(Failed::Incomplete(_))) {
                active.refuse();
            }
            result
        })
        .await
        .map_err(|err| Failed::Incomplete(format!("the capture worker stopped: {err}")))?
    }
}
