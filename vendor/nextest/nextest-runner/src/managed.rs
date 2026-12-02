//! Case capture inside the native runner's one guarded target scope.

mod active;

use active::Active;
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
        }
    }

    pub fn deadline(&self) -> Instant {
        self.deadline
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
            let result = groups.capture(command, deadline, grace, bytes);
            if matches!(result, Err(Failed::Incomplete(_))) {
                active.refuse();
            }
            result
        })
        .await
        .map_err(|err| Failed::Incomplete(format!("the capture worker stopped: {err}")))?
    }
}
