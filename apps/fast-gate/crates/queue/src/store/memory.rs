//! Serialize memory retirements under admission. Work that survived the last retirement only gets
//! another decision after that run's tree is gone and the machine has been sampled again.

use super::open::read_small;
use super::{Presence, Stage, Store, io};
use crate::launch::Watch;
use crate::model::{Lease, Registration};
use fast_gate_diag::{Diagnostic, Result, codes::queue as code};
use serde::{Deserialize, Serialize};

const FILE: &str = "memory-retirement.json";
const LOW: &str = "machine memory low";

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
enum Retirement {
    Watching,
    Stopping {
        boot: String,
        victim: Registration,
        why: String,
    },
}

impl Store {
    pub(crate) fn memory_stop(
        &self,
        caller: &Registration,
        watch: &Watch,
    ) -> Result<Option<String>> {
        if let Some(why) = self.retirement_for(caller)? {
            return Ok(Some(why));
        }
        if watch.breached().is_none() {
            return Ok(None);
        }
        // An early observation only wakes the controller. The one that authorizes a retirement
        // is read under the same lock as the selection and after the last victim has retired.
        let _admission = self.admission()?;
        self.check_pinned()?;
        self.step_memory(caller, watch)
    }

    fn step_memory(&self, caller: &Registration, watch: &Watch) -> Result<Option<String>> {
        let current = self.memory_state()?;
        if let Retirement::Stopping { victim, why, .. } = &current {
            if victim == caller {
                return Ok(Some(why.clone()));
            }
            if !self.retirement_complete(victim)? {
                return Ok(None);
            }
        }
        let scan = self.scan()?;
        let floor = scan
            .leases
            .iter()
            .filter_map(|l| l.lease.kept)
            .map(|k| k.floor)
            .max()
            .unwrap_or(0)
            .max(watch.floor);
        let why = match watch.sample() {
            Ok(reading) => reading.breach(floor),
            Err(why) => Some(why),
        };
        let next = match why {
            Some(why) => self.choose_retirement(scan.leases.iter().map(|l| &l.lease), why)?,
            None => Retirement::Watching,
        };
        if !matches!(
            (&current, &next),
            (Retirement::Watching, Retirement::Watching)
        ) {
            self.write_memory_state(&next)?;
        }
        Ok(reason(next, caller))
    }

    fn choose_retirement<'a>(
        &self,
        leases: impl Iterator<Item = &'a Lease>,
        why: String,
    ) -> Result<Retirement> {
        let mut eligible: Vec<_> = leases
            .filter(|l| l.ticket.parent.is_none() && l.grant.order.is_some())
            .collect();
        eligible.sort_unstable_by_key(|l| std::cmp::Reverse(l.grant.order));
        for lease in eligible {
            let victim = lease.ticket.registration();
            let Ok(launch) = self.registered_launch(&victim) else {
                continue;
            };
            if launch.stage != Stage::Running || launch.presence() == Presence::Absent {
                continue;
            }
            let Some(ack) = launch.ack.as_deref() else {
                continue;
            };
            if crate::launch::acknowledged_end(self, &victim.run, victim.seq, ack) {
                continue;
            }
            if let Some((pid, started)) = launch.supervisor
                && crate::machine::procs::running(pid, started).unwrap_or(false)
            {
                return Ok(Retirement::Stopping {
                    boot: super::boot_id()?.to_owned(),
                    victim,
                    why: format!("{LOW}: {why}"),
                });
            }
        }
        Ok(Retirement::Watching)
    }

    /// A committed retirement applies through the final acknowledgement even if the child exited
    /// normally before the launcher could send the first signal.
    pub(crate) fn retirement_for(&self, registration: &Registration) -> Result<Option<String>> {
        Ok(reason(self.memory_state()?, registration))
    }

    fn retirement_complete(&self, victim: &Registration) -> Result<bool> {
        let Some(record) = self.launch_record(&victim.run)? else {
            return Ok(self
                .lease_path(&victim.run)
                .symlink_metadata()
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound));
        };
        Ok(record.registered.is_some_and(|seq| seq != victim.seq)
            || record.stage == Stage::Ended
            || record.presence() == Presence::Absent)
    }

    /// An admitted command makes one last read immediately before forking. The same rule is used
    /// before fast-gate starts another producer inside that lease.
    pub(crate) fn memory_allows_start(
        &self,
        registration: &Registration,
        watch: &Watch,
    ) -> Result<()> {
        if let Some(why) = self.retirement_for(registration)? {
            return Err(Box::new(Diagnostic::error(&code::FLOOR_BROKEN, why)));
        }
        if self.cancelled(registration)? {
            return Err(Box::new(Diagnostic::error(
                &code::CANCELLED,
                "the run was cancelled",
            )));
        }
        let scan = self.scan()?;
        let kept = scan.leases.iter().filter_map(|l| l.lease.kept);
        let reserve = kept
            .map(|k| k.floor.max(k.memory))
            .max()
            .unwrap_or(0)
            .max(watch.floor);
        let reading = watch.sample().map_err(memory_wait)?;
        if reading.available < reserve {
            return Err(memory_wait(format!(
                "available memory is {}, below the reserve of {}",
                crate::bytes(reading.available),
                crate::bytes(reserve)
            )));
        }
        if let Some(p) = reading
            .full10
            .filter(|p| *p >= crate::schedule::PRESSURE_STOP)
        {
            return Err(memory_wait(format!("memory PSI full avg10 is {p:.2}%")));
        }
        Ok(())
    }

    fn memory_state(&self) -> Result<Retirement> {
        let path = self.root.join(FILE);
        let Some(raw) = read_small(&path)? else {
            return Ok(Retirement::Watching);
        };
        let value = serde_json::from_slice(&raw).map_err(|e| io(&path, "read", &e.into()))?;
        match &value {
            Retirement::Stopping { boot, .. } if boot != super::boot_id()? => {
                Ok(Retirement::Watching)
            }
            _ => Ok(value),
        }
    }

    fn write_memory_state(&self, state: &Retirement) -> Result<()> {
        let path = self.root.join(FILE);
        let text = serde_json::to_vec(state).map_err(|e| io(&path, "written", &e.into()))?;
        fast_gate_home::atomic::write(&path, &text)?;
        Ok(())
    }
}

fn reason(state: Retirement, registration: &Registration) -> Option<String> {
    match state {
        Retirement::Stopping { victim, why, .. } if &victim == registration => Some(why),
        Retirement::Watching | Retirement::Stopping { .. } => None,
    }
}

fn memory_wait(why: String) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::WOULD_WAIT,
        format!("{LOW}: new work did not start because {why}"),
    ))
}

#[cfg(test)]
mod tests;
