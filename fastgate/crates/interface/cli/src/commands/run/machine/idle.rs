//! The looks at the cores of a run whose cases may all wait for something.
//!
//! A case that waits for a timer or a server holds one of the run's threads and uses no core, and
//! nothing but the cores shows it. So while a run with a Rust target goes on, a thread of its
//! coordinator looks at them again and again, and the run's table says whether one more case may
//! start ([`Turns::look`]). After a look that measured nothing no such case starts.

use super::{Folder, Reserved, Work, is_rust};
use fastgate_lang_rust::builds::turn::{Busy, Turns};
use fastgate_queue::Lease;
use fastgate_queue::store::Cores;
use fastgate_workspace::config::Config;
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
        let targets = work.picked.targets.iter().map(String::as_str);
        Looks::start(&self.lease, &work.loaded.config, targets, || {
            Turns::open(run, self.allowance?, self.width).ok()
        })
    }
}

impl Looks {
    /// The looks for a run of `targets`, when one of them is a Rust target, because only those start
    /// their cases by the run's table.
    pub(super) fn start<'a>(
        lease: &Lease,
        config: &Config,
        mut targets: impl Iterator<Item = &'a str>,
        turns: impl FnOnce() -> Option<Turns>,
    ) -> Option<Self> {
        if !targets.any(|target| is_rust(&config.runs[target].kind)) {
            return None;
        }
        let turns = turns()?;
        let mut cores = lease.cores()?;
        let usual = cores.usual;
        Self::every(Cores::EVERY, turns, move || {
            let busy = cores.look()?;
            Some(Busy {
                run: hundredths(busy.run)?,
                machine: hundredths(busy.machine)?,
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
                if turns.look(look(), time).is_err() {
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

/// Never less than was measured. `None` for what is no count of cores.
fn hundredths(cores: f64) -> Option<u32> {
    (cores >= 0.0).then_some((cores * 100.0).ceil() as u32)
}

#[cfg(test)]
#[test]
fn what_is_no_count_of_cores_measured_nothing() {
    assert_eq!(hundredths(0.0), Some(0));
    assert_eq!(hundredths(1.001), Some(101));
    assert_eq!(hundredths(f64::INFINITY), Some(u32::MAX), "nothing is idle");
    for cores in [f64::NAN, -0.5, f64::NEG_INFINITY] {
        assert_eq!(hundredths(cores), None, "{cores}");
    }
}
