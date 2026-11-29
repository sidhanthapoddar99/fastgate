//! Waiting for a started command: its memory is sampled while it runs, and once the launcher exits
//! the slice is confirmed empty before the run is recorded as ended. The launcher keeps the floor
//! and ends the tree on a cancel, so this side only reads what it wrote.

use super::{Ack, Ended, Finished, GRACE, POLL, Start, Started, read_ack};
use crate::history::Measured;
use crate::machine;
use crate::model::now_ms;
use crate::store::{Stage, io};
use fast_gate_diag::{Diagnostic, codes::queue as code};
use std::time::Instant;

impl Started {
    /// The process ID of the launcher, the command's parent.
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// The process ID of the command, once the launcher has started it.
    pub fn command_pid(&self) -> Option<u32> {
        match read_ack(&self.ack) {
            Ok(Some(Ack {
                start: Start::Started(pid, _),
                ..
            })) => Some(pid),
            _ => None,
        }
    }

    /// Waits for the run to end, sampling its memory, then confirms that its slice is empty and
    /// reads what the slice measured. A run whose end cannot be told, or whose slice still holds a
    /// process, is FG8011, exit 3: its lease stays for as long as that is so.
    pub fn wait(mut self) -> fast_gate_diag::Result<Finished> {
        let (status, peak, running) = self.poll()?;
        let wall_ms = self.began.elapsed().as_millis() as u64;
        let ack = read_ack(&self.ack).map_err(|why| self.unknown(&why))?;
        let used = self.settle()?;
        let ended = self.ended(ack.as_ref(), status, running)?;
        self.stage(Stage::Ended)?;
        // The acknowledgement goes only now, once the run is known to have ended.
        let _ = std::fs::remove_file(&self.ack);
        let measured = used
            .filter(|_| matches!(ended, Ended::Exited(_)))
            .and_then(|u| Some((u, peak_of(peak)?)))
            .map(|(u, peak)| Measured {
                at_ms: now_ms(),
                peak,
                cpu_usec: u.cpu_usec,
                wall_ms,
            });
        Ok(Finished {
            ended,
            wall_ms,
            measured,
            left: ack.map_or(0, |a| a.left),
            unmeasured: match (&self.slice, self.unmeasured) {
                (_, Some(why)) => Some(why),
                (None, None) => Some("no systemd user scope could be made".to_owned()),
                (Some(_), None) => Some("its memory was not sampled while it ran".to_owned()),
            }
            .filter(|_| measured.is_none()),
            warnings: self.warnings,
        })
    }

    /// Waits for the launcher to exit, sampling the slice's memory and moving the run to `Running`
    /// once the launcher says the command started. Returns the launcher's exit, the peak, and
    /// whether the command was seen to start.
    fn poll(&mut self) -> fast_gate_diag::Result<(std::process::ExitStatus, Option<u64>, bool)> {
        let pidfd = machine::procs::pin(self.child.id()).map_err(|why| self.unknown(&why))?;
        let mut peak: Option<u64> = None;
        let mut running = false;
        loop {
            // Sampled before each wait too, so a run shorter than one wait still has a sample.
            if let Some(used) = self.slice.as_ref().and_then(|s| machine::usage(&s.dir())) {
                peak = Some(peak.map_or(used.memory, |p| p.max(used.memory)));
            }
            let exited = machine::procs::exited_within(&pidfd, POLL);
            if !running && self.command_pid().is_some() {
                running = true;
                self.stage(Stage::Running)?;
            }
            if exited {
                // The launcher has exited, so this returns at once.
                let status = self
                    .child
                    .wait()
                    .map_err(|e| io(&self.ack, "waited for", &e))?;
                return Ok((status, peak, running));
            }
        }
    }

    /// Confirms the run's slice empty, giving it [`GRACE`] and then systemd's stop, and reads its
    /// usage first. A slice that still holds a process, or cannot be read, is an error.
    fn settle(&self) -> fast_gate_diag::Result<Option<machine::Usage>> {
        let Some(slice) = &self.slice else {
            return Ok(None);
        };
        let dir = slice.dir();
        let end = Instant::now() + GRACE;
        while crate::store::populated(&dir).unwrap_or(true) && Instant::now() < end {
            std::thread::sleep(POLL);
        }
        let used = machine::usage(&dir);
        slice.stop();
        match crate::store::populated(&dir) {
            Ok(false) => Ok(used),
            Ok(true) => Err(self.unknown("its slice still holds a process after it was stopped")),
            Err(why) => Err(self.unknown(&why)),
        }
    }

    /// How the run ended, from what the launcher wrote, its exit, and the cancel mark.
    fn ended(
        &self,
        ack: Option<&Ack>,
        status: std::process::ExitStatus,
        running: bool,
    ) -> fast_gate_diag::Result<Ended> {
        let cancelled = self.store.is_cancelled(&self.run);
        let Some(ack) = ack else {
            if running {
                return Err(self.unknown("its launcher's acknowledgement is gone"));
            }
            return Ok(if cancelled {
                Ended::Cancelled(None)
            } else {
                Ended::NotRun(format!("its launcher never ran ({status})"))
            });
        };
        Ok(match (&ack.start, &ack.retired, ack.end) {
            (Start::Cancelled, ..) => Ended::Cancelled(None),
            (Start::Failed(why), ..) => Ended::NotRun(why.clone()),
            (Start::Started(..), Some(why), Some(_)) => Ended::Retired(why.clone()),
            (Start::Started(..), None, Some(end)) if cancelled => Ended::Cancelled(Some(end)),
            (Start::Started(..), None, Some(end)) => Ended::Exited(end),
            (Start::Started(..), _, None) => {
                let trouble = ack
                    .trouble
                    .as_deref()
                    .map_or(String::new(), |t| format!(": {t}"));
                let why = format!("its launcher ended ({status}) before the command did{trouble}");
                return Err(self.unknown(&why));
            }
        })
    }

    fn stage(&self, stage: Stage) -> fast_gate_diag::Result<()> {
        if self.owns {
            let a = self.store.admission()?;
            self.store.set_stage(&a, &self.run, stage)?;
        }
        Ok(())
    }

    /// The run's end cannot be told.
    fn unknown(&self, why: &str) -> Box<Diagnostic> {
        Box::new(Diagnostic::error(
            &code::COMMAND_NOT_RUN,
            format!("how run {} ended cannot be told: {why}", self.run),
        ))
    }
}

/// The run's peak from its samples: only ever the sampled use less the cache the kernel can drop,
/// the measure every ask is made in, never the kernel's own peak, which counts that cache. With
/// no sample above zero the run is not measured.
fn peak_of(sampled: Option<u64>) -> Option<u64> {
    sampled.filter(|p| *p > 0)
}

#[cfg(test)]
mod tests {
    use super::peak_of;

    #[test]
    fn a_run_with_no_sample_is_not_measured() {
        assert_eq!(peak_of(None), None);
        assert_eq!(peak_of(Some(0)), None);
        assert_eq!(peak_of(Some(5)), Some(5));
    }
}
