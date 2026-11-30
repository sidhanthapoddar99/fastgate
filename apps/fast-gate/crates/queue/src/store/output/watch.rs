use super::{GenerationId, RootIdentity, Store, measure};
use crate::model::Registration;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Active only in the exact owning supervisor. Peak samples need no ledger write during work.
pub(crate) struct OutputWatch {
    pub(super) id: GenerationId,
    pub(super) path: PathBuf,
    pub(super) root: RootIdentity,
    pub(super) logical: PathBuf,
    pub(super) cap: u64,
    pub(super) floor: Option<crate::model::Amount>,
    pub(super) peak: u64,
    pub(super) next_sample: Instant,
}

impl OutputWatch {
    pub(crate) fn sample(&mut self) -> Result<(), String> {
        if Instant::now() >= self.next_sample {
            self.measure()?;
        }
        Ok(())
    }

    pub(crate) fn finish(
        mut self,
        store: &Store,
        registration: &Registration,
    ) -> Result<(), String> {
        let bytes = self.measure()?;
        let deadline = store
            .job_deadline(registration)
            .map_err(|error| error.cause)?;
        let content = super::fingerprint::staged_digest(
            self.path,
            self.root,
            self.logical,
            self.cap,
            deadline,
        )
        .map_err(|error| format!("retired output could not be sealed: {error}"))?;
        crate::bounded_io::within(Some(deadline), || {
            store.record_output_measure(&self.id, registration, self.peak, bytes, content)
        })
        .map_err(|error| error.cause)
    }

    fn measure(&mut self) -> Result<u64, String> {
        let bytes = measure::allocated(&self.path, self.root, self.cap)
            .map_err(|error| format!("shared output could not be measured: {error}"))?;
        self.peak = self.peak.max(bytes);
        if self.peak > self.cap {
            return Err(format!(
                "shared output measured {} beyond its {} budget",
                crate::bytes(self.peak),
                crate::bytes(self.cap)
            ));
        }
        if let Some(floor) = self.floor {
            self.disk_floor(floor)?;
        }
        self.next_sample = Instant::now() + Duration::from_millis(100);
        Ok(bytes)
    }

    fn disk_floor(&self, floor: crate::model::Amount) -> Result<(), String> {
        let reading = crate::disk::Space::read(&self.path, floor)
            .map_err(|error| format!("shared output disk floor could not be read: {error}"))?
            .ok_or("the shared output's backing is no longer disk")?;
        if reading.available < reading.floor {
            return Err("the shared output's filesystem reached the disk floor".into());
        }
        Ok(())
    }
}
