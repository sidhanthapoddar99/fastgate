//! A terminal interrupt closes the invocation even while its coordinator is placing a worker.

use super::Interrupt;
use crate::jobs::invocation::Close;
use crate::model::Registration;
use crate::store::JobLedger;
use signal_hook::iterator::{Handle, Signals};
use std::io;
use std::sync::atomic::Ordering;
use std::thread::JoinHandle;

pub struct InvocationInterrupt {
    handle: Handle,
    waiter: Option<JoinHandle<()>>,
}

impl Interrupt {
    /// Wake on a terminal signal and commit the same close that fences the final handoff.
    pub fn close_invocation_on_signal(
        &self,
        ledger: JobLedger,
        registration: Registration,
    ) -> io::Result<InvocationInterrupt> {
        let mut signals = Signals::new(super::STOP_SIGNALS)?;
        let handle = signals.handle();
        let asked = self.asked.clone();
        let waiter = std::thread::Builder::new().spawn(move || {
            if asked.load(Ordering::Relaxed) || signals.forever().next().is_some() {
                let _ = ledger.close_invocation(
                    &registration,
                    Close::Stop("the coordinator was interrupted".into()),
                );
            }
        })?;
        Ok(InvocationInterrupt {
            handle,
            waiter: Some(waiter),
        })
    }
}

impl Drop for InvocationInterrupt {
    fn drop(&mut self) {
        self.handle.close();
        if let Some(waiter) = self.waiter.take() {
            let _ = waiter.join();
        }
    }
}
