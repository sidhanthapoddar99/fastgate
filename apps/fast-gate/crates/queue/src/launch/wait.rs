//! Waiting for a started command: its memory is sampled and the floor watched while it runs, and
//! once it exits the slice gets a grace to empty before what is left is stopped.

use super::{Ack, Ended, Finished, GRACE, POLL, Started, Watch, read_ack};
use crate::history::Measured;
use crate::machine;
use crate::model::now_ms;
use crate::scope;
use crate::store::{Stage, io};
use std::time::Instant;

impl Started {
    /// The process ID of the command, which its launcher became.
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Waits for the command to end, sampling its memory. Then gives the slice [`GRACE`] to empty,
    /// stops whatever is left, and reads what the slice measured.
    pub fn wait(mut self) -> fast_gate_diag::Result<Finished> {
        let (status, peak) = self.poll()?;
        let ack = read_ack(&self.ack);
        let _ = std::fs::remove_file(&self.ack);
        let wall_ms = self.began.elapsed().as_millis() as u64;
        let (left, used) = self.settle();
        self.stage(Stage::Ended)?;
        let ended = match self.retired.take() {
            Some((why, ..)) => Ended::Retired(why),
            None => ended(ack, status, self.store.is_cancelled(&self.run)),
        };
        let measured = used
            .filter(|_| matches!(ended, Ended::Exited(_)))
            .map(|u| Measured {
                at_ms: now_ms(),
                // A run shorter than one sample has no sampled peak worth the name.
                peak: peak.filter(|p| *p > 0).or(u.peak).unwrap_or(u.memory),
                cpu_usec: u.cpu_usec,
                wall_ms,
            });
        Ok(Finished {
            ended,
            wall_ms,
            measured,
            left,
        })
    }

    /// Waits for the launcher to exit, sampling the slice's memory and moving the run to `Running`
    /// once the launcher says the command started. Returns the exit status and the peak sampled.
    fn poll(&mut self) -> fast_gate_diag::Result<(std::process::ExitStatus, Option<u64>)> {
        let mut peak: Option<u64> = None;
        let mut running = false;
        loop {
            let done = self
                .child
                .try_wait()
                .map_err(|e| io(&self.ack, "waited for", &e))?;
            if let Some(status) = done {
                return Ok((status, peak));
            }
            if let Some(used) = self.slice.as_ref().and_then(|s| machine::usage(&s.dir())) {
                peak = Some(peak.map_or(used.memory, |p| p.max(used.memory)));
            }
            if !running && read_ack(&self.ack) == Some(Ack::Started) {
                running = true;
                self.stage(Stage::Running)?;
            }
            self.keep_floor();
            std::thread::sleep(POLL);
        }
    }

    /// Retires the run once the floor stops holding: SIGTERM to every process of the command, as a
    /// cancel sends, then SIGKILL to what is left after [`GRACE`].
    fn keep_floor(&mut self) {
        match &mut self.retired {
            None => {
                if let Some(why) = self.watch.as_ref().and_then(Watch::breached) {
                    self.signal(false);
                    self.retired = Some((why, Instant::now(), false));
                }
            }
            Some((_, at, forced)) if !*forced && at.elapsed() > GRACE => {
                *forced = true;
                self.signal(true);
            }
            Some(_) => {}
        }
    }

    /// Signals every process of the command: through its scope, else its process group.
    fn signal(&self, hard: bool) {
        match (&self.slice, hard) {
            (Some(s), false) => drop(scope::kill(&s.scope)),
            (Some(s), true) => drop(scope::kill_hard(&s.scope)),
            (None, false) => machine::procs::signal_child_group(self.child.id()),
            (None, true) => machine::procs::kill_child_group(self.child.id()),
        }
    }

    /// Waits up to [`GRACE`] for the slice to empty, reads its usage, then stops it. Returns how
    /// many processes were left to stop.
    fn settle(&self) -> (usize, Option<machine::Usage>) {
        let Some(slice) = &self.slice else {
            return (0, None);
        };
        let end = Instant::now() + GRACE;
        // A `cgroup.events` that cannot be read counts as populated: the grace runs out first.
        while crate::store::populated(&slice.dir()).unwrap_or(true) && Instant::now() < end {
            std::thread::sleep(POLL);
        }
        let left = scope::processes(&slice.dir());
        let used = machine::usage(&slice.dir());
        slice.stop();
        (left, used)
    }

    fn stage(&self, stage: Stage) -> fast_gate_diag::Result<()> {
        if self.owns {
            let a = self.store.admission()?;
            self.store.set_stage(&a, &self.run, stage)?;
        }
        Ok(())
    }
}

/// How the run ended, from what the launcher wrote, the launcher's exit, and the cancel mark.
fn ended(ack: Option<Ack>, status: std::process::ExitStatus, cancelled: bool) -> Ended {
    match ack {
        None if cancelled => Ended::Cancelled(None),
        None => Ended::NotRun(format!("its launcher never ran ({status})")),
        Some(Ack::Cancelled) => Ended::Cancelled(None),
        Some(Ack::Failed(why)) => Ended::NotRun(why),
        Some(Ack::Started) if cancelled => Ended::Cancelled(Some(status)),
        Some(Ack::Started) => Ended::Exited(status),
    }
}
