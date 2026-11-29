//! A group ID is recycled only after its last member leaves. A surviving member's own
//! start time can verify the group even if its original leader and direct child are gone.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub(crate) struct GroupWitness {
    markers: PathBuf,
    observed: BTreeMap<u32, u64>,
    next: Instant,
}

impl GroupWitness {
    pub(crate) fn new(ack: &Path) -> Self {
        Self {
            markers: super::markers(ack),
            observed: BTreeMap::new(),
            next: Instant::now(),
        }
    }

    pub(crate) fn refresh(&mut self, child: u32) -> Result<(), String> {
        if Instant::now() < self.next {
            return Ok(());
        }
        self.next = Instant::now() + Duration::from_millis(250);
        let now = super::members(&self.markers, child)?;
        if now == self.observed {
            return Ok(());
        }
        let file = self.markers.join("members.json");
        let tmp = self.markers.join(".members.new");
        let data = serde_json::to_vec(&now).map_err(|e| e.to_string())?;
        if data.len() > crate::bounded_io::MAX_BYTES {
            return Err("the fallback group identity exceeds 1 MiB".into());
        }
        std::fs::write(&tmp, data)
            .and_then(|()| std::fs::rename(&tmp, &file))
            .map_err(|e| format!("{} could not be written: {e}", file.display()))?;
        self.observed = now;
        Ok(())
    }
}

pub(crate) fn anchors(ack: &Path) -> Result<BTreeMap<u32, u64>, String> {
    let file = super::markers(ack).join("members.json");
    let raw = crate::store::read_small(&file).map_err(|e| e.cause)?;
    raw.map_or_else(
        || Ok(BTreeMap::new()),
        |raw| {
            serde_json::from_slice(&raw)
                .map_err(|e| format!("{} cannot be read: {e}", file.display()))
        },
    )
}
