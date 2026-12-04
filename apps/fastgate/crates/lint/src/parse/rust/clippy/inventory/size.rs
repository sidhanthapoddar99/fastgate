//! Charge retained Cargo records against the same allowance as their trace.

use super::{CargoArtifact, CargoBuildScript, CargoDebuginfo, CargoInventory};
use std::path::PathBuf;

impl CargoInventory {
    pub(super) fn header_bytes(&self) -> usize {
        size_of::<Self>() + self.workspace.capacity() + self.target_dir.capacity() + 128
    }
}

impl CargoArtifact {
    pub(super) fn retained_bytes(&self) -> usize {
        // Allow spare vector capacity and the allocator's minimum size per allocation.
        let fixed = 4 * size_of::<Self>() + 128;
        fixed
            + self.package_id.capacity()
            + self.manifest_path.capacity()
            + self.target.source.capacity()
            + self.target.name.capacity()
            + self.target.edition.capacity()
            + self.profile.opt_level.capacity()
            + match &self.profile.debuginfo {
                CargoDebuginfo::Named(mode) => mode.capacity(),
                _ => 0,
            }
            + strings(&self.target.kind)
            + strings(&self.target.crate_types)
            + strings(&self.features)
            + self.executable.as_ref().map_or(0, PathBuf::capacity)
            + self
                .outputs
                .iter()
                .map(|path| 4 * size_of::<PathBuf>() + path.capacity())
                .sum::<usize>()
    }
}

impl CargoBuildScript {
    pub(super) fn retained_bytes(&self) -> usize {
        4 * size_of::<Self>()
            + 128
            + self.package_id.capacity()
            + self.out_dir.capacity()
            + strings(&self.linked_libs)
            + strings(&self.linked_paths)
            + strings(&self.cfgs)
            + strings(&self.env_names)
    }
}

fn strings<'a>(values: impl IntoIterator<Item = &'a String>) -> usize {
    values
        .into_iter()
        .map(|value| 4 * size_of::<String>() + value.capacity())
        .sum()
}
