//! The looks at the cores of a run whose cases may all wait for something.
//!
//! A case that waits for a timer or a server holds one of the run's threads and uses no core, and
//! nothing but the cores shows it. So while a run with a Rust target goes on, a thread of its
//! coordinator looks at them again and again, and the run's table says whether one more case may
//! start ([`Turns::look`]). A look that measured nothing says nothing, and no such case starts.

use super::{Folder, Reserved, Work, is_rust};
use fastgate_lang_rust::builds::turn::{Busy, Turns};
use fastgate_queue::Lease;
use fastgate_queue::store::Cores;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::Duration;

/// The looks, until this is dropped.
pub(in crate::commands::run) struct Looks {
    ends: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Reserved {
    /// The looks for a run in the folder `run` that has no coordinator, when it has a Rust target.
    pub(in crate::commands::run) fn looks(&self, work: &Work<'_>, run: &Folder) -> Option<Looks> {
        let runs = &work.loaded.config.runs;
        let mut targets = work.picked.targets.iter();
        if !targets.any(|target| is_rust(&runs[target].kind)) {
            return None;
        }
        let turns = Turns::open(run, self.allowance?, self.width).ok()?;
        Looks::start(&self.lease, turns)
    }
}

impl Looks {
    pub(super) fn start(lease: &Lease, turns: Turns) -> Option<Self> {
        let mut cores = lease.cores()?;
        let usual = cores.usual;
        Self::every(Cores::EVERY, turns, move || {
            let busy = cores.look()?;
            Some(Busy {
                run: hundredths(busy.run),
                machine: hundredths(busy.machine),
                usual,
            })
        })
    }

    /// Tells `turns` what each `look` finds, which counts until the next one.
    fn every(
        time: Duration,
        turns: Turns,
        mut look: impl FnMut() -> Option<Busy> + Send + 'static,
    ) -> Option<Self> {
        let (ends, ended) = mpsc::channel();
        let looks = move || {
            // The first one only begins the first interval.
            look();
            while ended.recv_timeout(time) == Err(RecvTimeoutError::Timeout) {
                // A table that cannot be written stops the run at its next launch.
                if look().is_some_and(|busy| turns.look(busy, time).is_err()) {
                    return;
                }
            }
        };
        let thread = std::thread::Builder::new().name("idle-cores".into());
        Some(Self {
            ends: Some(ends),
            thread: Some(thread.spawn(looks).ok()?),
        })
    }
}

impl Drop for Looks {
    fn drop(&mut self) {
        drop(self.ends.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Never less than was measured.
fn hundredths(cores: f64) -> u32 {
    (cores * 100.0).ceil() as u32
}
