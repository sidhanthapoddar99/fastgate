//! Record the space one compiler requested, whether or not it fit.
use super::{Identity, Kind, Pool, Slot, pressure, sum};
use std::io;
use std::path::Path;

/// The clock of a file's time moves in steps, so a new file can look this much older than it is.
const FILE_CLOCK_MS: u64 = 10;

impl Pool {
    pub(super) fn pending(&self) -> io::Result<u64> {
        self.slots
            .values()
            .filter(|slot| !slot.output)
            .try_fold(0, |n, slot| sum(n, slot.pending))
    }

    pub(super) fn track(
        &mut self,
        key: &Path,
        growth: u64,
        fits: bool,
        output: bool,
    ) -> io::Result<()> {
        if !output && (!fits || self.demand.active()) {
            let reserved = self.pending()?;
            if let Some(peak) =
                self.demand
                    .record(key, reserved, growth, fits, self.grant.min(self.budget))
            {
                pressure::wake(&self.wake, peak);
            }
        }
        if fits {
            Ok(())
        } else {
            Err(io::Error::other("ram.budget is full"))
        }
    }

    pub(super) fn claim(
        &mut self,
        key: &Path,
        source: &Path,
        size: u64,
        growth: u64,
        kind: Kind,
        writer: &str,
    ) -> io::Result<()> {
        let output = matches!(kind, Kind::Output { .. });
        let (package, program) = match kind {
            Kind::Notes(name) => (name, false),
            Kind::Output { program } => (
                source
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                program,
            ),
        };
        let identity = Identity::of(&source.symlink_metadata()?);
        let slot = self.slots.entry(key.to_owned()).or_insert_with(|| Slot {
            source: source.to_owned(),
            identity,
            bytes: 0,
            pending: 0,
            work_us: 0,
            writer: String::new(),
            since_ms: 0,
            stamp: 0,
            estimate: size,
            output,
            package,
            program,
        });
        if slot.identity != identity || slot.source != source || slot.output != output {
            return Err(io::Error::other("the disk seed was replaced"));
        }
        self.clock = sum(self.clock, 1)?.max(fastgate_base::time::now_ms());
        slot.stamp = self.clock;
        slot.program = program;
        slot.estimate = size;
        if slot.pending == 0 {
            writer.clone_into(&mut slot.writer);
            slot.since_ms = fastgate_base::time::now_ms().saturating_sub(FILE_CLOCK_MS);
        }
        slot.pending = sum(slot.pending, growth)?;
        Ok(())
    }
}
