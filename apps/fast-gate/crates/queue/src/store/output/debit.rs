use super::{Generation, JobLedger, OutputCap, Phase, Store, boot_id, refused};
use crate::model::RunId;
use fast_gate_diag::Result;
use std::collections::BTreeMap;
use std::path::Path;

/// Capacity committed before a producer's first write. If a mount's identity cannot be seen
/// on this boot, keep that charge against any disk until verified recovery.
#[derive(Debug, Default)]
pub(crate) struct DiskReserves {
    pub(super) devices: BTreeMap<u64, u64>,
    pub(super) unknown: u64,
}

impl DiskReserves {
    pub(crate) fn bytes(&self, device: u64) -> u64 {
        self.unknown
            .saturating_add(self.devices.get(&device).copied().unwrap_or_default())
    }

    fn add(&mut self, claim: Generation, boot: &str) {
        let OutputCap::Disk { bytes, .. } = claim.manifest.cap else {
            return;
        };
        let allocation = match &claim.phase {
            Phase::Declared | Phase::Released => return,
            Phase::Reserved(allocation)
            | Phase::Filling { allocation, .. }
            | Phase::Measured { allocation, .. }
            | Phase::Protecting { allocation, .. }
            | Phase::Published { allocation, .. }
            | Phase::Removing { allocation, .. } => allocation,
        };
        let amount = if claim.boot == boot {
            self.devices.entry(allocation.parent_id.device).or_default()
        } else {
            &mut self.unknown
        };
        *amount = amount.saturating_add(bytes.get());
    }
}

impl Store {
    pub(in crate::store) fn output_disk_reserves(&self) -> Result<DiskReserves> {
        let Some(ledger) = self.jobs().filter(|ledger| ledger.outputs_enabled()) else {
            return Ok(DiskReserves::default());
        };
        let boot = boot_id()?;
        let mut reserves = DiskReserves::default();
        for record in ledger.output_records()? {
            reserves.add(record, boot);
        }
        Ok(reserves)
    }
}

impl JobLedger {
    pub(super) fn output_records(&self) -> Result<Vec<Generation>> {
        let mut records = Vec::new();
        for path in crate::store::entries::list_where(self.root(), |path| name(path).is_some())? {
            let Some(run) = name(&path) else {
                continue;
            };
            let run = RunId::new(run)?;
            if let Some(record) = self.read_output(&run)? {
                records.push(record);
            }
        }
        Ok(records)
    }
}

fn name(path: &Path) -> Option<&str> {
    path.file_name()?
        .to_str()?
        .strip_prefix("output-")?
        .strip_suffix(".json")
}

pub(super) fn check_room(
    store: &Store,
    run: &RunId,
    space: &crate::disk::Space,
    cap: u64,
) -> Result<()> {
    let held = store.output_disk_reserves()?.bytes(space.filesystem_device);
    let required = space.floor.saturating_add(held).saturating_add(cap);
    if space.available < required {
        return Err(refused(
            run,
            &format!(
                "the output filesystem has {} available and needs {} for its floor and output reservations",
                crate::bytes(space.available),
                crate::bytes(required),
            ),
        ));
    }
    Ok(())
}
