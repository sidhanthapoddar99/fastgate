//! One command beside the target's other work: a Cargo build beside cases that already run, or a
//! doctest call on one of the target's test slots. It gets a home of its own inside the target's,
//! so its stop and the proof that its processes are gone reach nothing else of the target.

use super::{Captured, Launcher, Retire, clock};
use fastgate_base::sync::lock;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_exec::producer::cases_apart;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// How a command ended and, apart from that, whether its processes are gone: a command that failed
/// to start or to report may still have left some.
pub struct Apart {
    pub ran: fastgate_diag::Result<Captured>,
    pub retired: fastgate_diag::Result<Retire>,
}

impl Launcher {
    /// Whether a command can run beside the target's other work and be stopped alone.
    pub fn holds_apart(&self) -> bool {
        cases_apart(self.home.slice().as_deref())
    }

    /// Runs the one command that `run` starts and then shows its processes gone. Where a home of
    /// its own is not to be had, nothing else of the target may run beside it.
    pub fn apart(
        &self,
        deadline: Instant,
        run: impl FnOnce(&Self) -> fastgate_diag::Result<Captured>,
    ) -> Apart {
        // The proof takes as long as the processes take to go.
        let _runs = clock::running();
        // One freeze settles the command.
        if !self.holds_apart() {
            self.deferred.store(true, Ordering::Relaxed);
            let ran = run(self);
            self.deferred.store(false, Ordering::Relaxed);
            let retired = self.freeze();
            return Apart { ran, retired };
        }
        let own = match self.nested(deadline) {
            Ok(own) => own,
            Err(why) => {
                return Apart {
                    ran: Err(Diagnostic::error(&code::CANNOT_START, why).boxed()),
                    retired: Ok(Retire::Clean),
                };
            }
        };
        lock(&self.charges).starting(self.home.locate().as_deref());
        self.launched.store(true, Ordering::Relaxed);
        let ran = run(&own);
        // Its home's peak is read while the home still exists.
        let peak = own.home.sample().peak_bytes;
        let retired = own.freeze();
        self.joined(own, peak);
        Apart { ran, retired }
    }

    /// A launcher like this one whose home lies inside this one's.
    fn nested(&self, deadline: Instant) -> Result<Self, String> {
        let index = self.starts.fetch_add(1, Ordering::Relaxed);
        let home = self.home.case(index as usize, deadline)?;
        let stem = self.log_path.file_stem().unwrap_or_default();
        let marker = format!("{}-{index}", stem.to_string_lossy());
        Ok(Self {
            root: self.root.clone(),
            wrap: self.wrap.clone(),
            env: self.env.clone(),
            unexported_env: self.unexported_env.clone(),
            removed_env: self.removed_env.clone(),
            own_env: self.own_env.clone(),
            isolated_environment: self.isolated_environment,
            log: Arc::clone(&self.log),
            log_path: self.log_path.clone(),
            file_markers: Some(self.log_path.with_file_name(marker)),
            whole: self.whole.clone(),
            redactor: Mutex::new(self.redactor()),
            home: home.for_launcher(),
            grace: self.grace,
            forced: AtomicBool::new(false),
            starts: AtomicU32::new(0),
            launched: AtomicBool::new(false),
            faults: Mutex::new(Vec::new()),
            left: Mutex::new(None),
            work_check: self.work_check.clone(),
            room_limit: self.room_limit,
            lease_slice: self.lease_slice.clone(),
            hold_unit: self.hold_unit,
            log_failed: AtomicBool::new(false),
            exited: Mutex::new(Vec::new()),
            charges: Mutex::new(super::Charges::new()),
            exports: self.exports.clone(),
            connections: self.connections.clone(),
            requests: self.requests.clone(),
            loss: self.loss.clone(),
            resource_deadline: self.resource_deadline,
            work: Arc::clone(&self.work),
            apart_peak: AtomicU64::new(0),
            unproven: AtomicBool::new(false),
            deferred: AtomicBool::new(true),
        })
    }

    /// Takes over what the nested launcher `own` saw, so the target's verdict weighs it.
    fn joined(&self, own: Self, peak: Option<u64>) {
        self.apart_peak
            .fetch_max(peak.unwrap_or(0), Ordering::Relaxed);
        if own.forced.load(Ordering::Relaxed) {
            self.forced.store(true, Ordering::Relaxed);
        }
        if own.unproven.load(Ordering::Relaxed) {
            self.unproven.store(true, Ordering::Relaxed);
        }
        if own.log_failed.load(Ordering::SeqCst) {
            self.log_failed.store(true, Ordering::SeqCst);
        }
        lock(&self.faults).append(&mut lock(&own.faults));
        if let Some(left) = lock(&own.left).take() {
            self.keep_longest(left);
        }
        // A child whose end was never read is this launcher's to reap, or it stays unproven.
        lock(&self.exited).append(&mut lock(&own.exited));
    }
}
