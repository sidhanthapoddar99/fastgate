/// The machine-wide ceiling for retained targets and reserved cache growth. Live admission,
/// writer memory limits and verified tmpfs capacity still govern each claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Budget {
    Configured(u64),
    Unconfigured,
}

impl Budget {
    /// The budget for an explicit byte count, zero included, or for none.
    pub fn from_bytes(bytes: Option<u64>) -> Self {
        bytes.map_or(Self::Unconfigured, Self::Configured)
    }

    pub fn bytes(self) -> u64 {
        match self {
            Self::Configured(bytes) => bytes,
            Self::Unconfigured => 0,
        }
    }
}

/// A verified checkout's retained bytes and any extra room held for an active writer.
#[derive(Debug, serde::Serialize)]
pub struct Holding {
    pub checkout: std::path::PathBuf,
    pub retained_bytes: u64,
    pub reserved_growth_bytes: u64,
    /// Active checkouts do not have an idle clock.
    pub idle_ms: Option<u64>,
    /// Filled from the current machine policy by the caller.
    pub empty_in_ms: Option<u64>,
}

/// Read-only inventory for doctor and its budget proposal.
#[derive(Debug, Default)]
pub struct Inventory {
    pub occupied_bytes: u64,
    pub checkouts: Vec<Holding>,
    pub tmpfs_total_bytes: u64,
    pub mount: &'static str,
    pub tmpfs_free_bytes: u64,
    pub recent_retained_bytes: Option<u64>,
    pub recent_peak_bytes: Option<u64>,
}

/// Summary of RAM build cache activity for one run, including per-crate incremental note outcomes.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PlacementSummary {
    pub notes: Vec<String>,
    pub admitted: u64,
    pub spilled: u64,
    pub units: usize,
    pub units_in_ram: usize,
    /// Distinct reasons crate builds fell back to disk, sorted most frequent first.
    pub disk_reasons: Vec<(String, usize)>,
    /// The bytes that the compilers of each check wrote to RAM. `None` when not all were measured.
    pub written: Option<std::collections::BTreeMap<String, u64>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ram_building_is_opt_in_even_when_the_machine_has_room() {
        let budget = Budget::from_bytes(None);
        assert_eq!(budget, Budget::Unconfigured);
        assert_eq!(budget.bytes(), 0);
        assert_eq!(Budget::from_bytes(Some(0)), Budget::Configured(0));
    }
}
