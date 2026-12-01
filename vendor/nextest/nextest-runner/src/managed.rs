//! Case capture inside the native runner's one guarded target scope.

mod active;

use active::Active;
use fast_gate_process::process::capture::{ByteBudget, CASE_LEASE_ENV, Failed, RawOutput, capture_case};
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
}

impl Managed {
    pub fn new(deadline: Instant, case_cap: Duration, bytes: usize, lease: Option<String>) -> Self {
        Self {
            deadline,
            case_cap,
            bytes: ByteBudget::new(bytes),
            active: Arc::default(),
            lease: lease.map(Arc::from),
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
        let grace = leak_grace.unwrap_or(Duration::from_secs(2));
        if let Some(lease) = &self.lease {
            command.env(CASE_LEASE_ENV, lease.as_ref());
        }
        let bytes = self.bytes.clone();
        let active = Arc::clone(&self.active);
        tokio::task::spawn_blocking(move || {
            let _claim = active.enter()?;
            capture_case(command, deadline, grace, bytes)
        })
        .await
        .map_err(|err| Failed::Incomplete(format!("the capture worker stopped: {err}")))?
    }
}
