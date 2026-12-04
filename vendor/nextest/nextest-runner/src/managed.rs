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

type CaseCapture =
    dyn Fn(&CaseGroups, &str, Command, Instant, Duration, ByteBudget) -> CapturedCase + Send + Sync;

/// A case verdict and the time the guard settled it, before any recording work.
pub struct CapturedCase {
    pub outcome: Result<RawOutput, Failed>,
    pub(crate) completed_at: Option<Instant>,
}

impl CapturedCase {
    pub fn guard_finished(outcome: Result<RawOutput, Failed>) -> Self {
        Self {
            outcome,
            completed_at: Some(Instant::now()),
        }
    }

    fn ordinary(outcome: Result<RawOutput, Failed>) -> Self {
        Self {
            outcome,
            completed_at: None,
        }
    }
}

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

    /// The exact lease this managed scope supplies to case commands.
    pub fn case_lease(&self) -> Option<&str> {
        self.lease.as_deref()
    }

    /// A capture adapter for real cases, after nextest has assembled the final command.
    pub fn with_case_capture(
        mut self,
        capture: impl Fn(&CaseGroups, &str, Command, Instant, Duration, ByteBudget) -> CapturedCase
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
        self.capture(command, settings_cap, leak_grace, None)
            .await
            .outcome
    }

    pub(crate) async fn run_case(
        &self,
        id: impl FnOnce() -> String,
        command: Command,
        settings_cap: Option<Duration>,
        leak_grace: Duration,
    ) -> CapturedCase {
        let id = self.case_capture.as_ref().map(|_| id());
        self.capture(command, settings_cap, Some(leak_grace), id)
            .await
    }

    async fn capture(
        &self,
        mut command: Command,
        settings_cap: Option<Duration>,
        leak_grace: Option<Duration>,
        id: Option<String>,
    ) -> CapturedCase {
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
                let outcome = capture_case(command, deadline, Duration::from_secs(2), bytes);
                return Ok(CapturedCase::ordinary(outcome));
            };
            let groups = groups.ok_or_else(|| {
                Failed::Incomplete("case execution requires a guarded case cgroup".into())
            })?;
            let captured = match (capture, id) {
                (Some(capture), Some(id)) => capture(&groups, &id, command, deadline, grace, bytes),
                _ => CapturedCase::ordinary(groups.capture(command, deadline, grace, bytes)),
            };
            if matches!(captured.outcome, Err(Failed::Incomplete(_))) {
                active.refuse();
            }
            Ok(captured)
        })
        .await
        .unwrap_or_else(|err| {
            Err(Failed::Incomplete(format!(
                "the capture worker stopped: {err}"
            )))
        })
        .unwrap_or_else(|failure| CapturedCase::ordinary(Err(failure)))
    }
}
