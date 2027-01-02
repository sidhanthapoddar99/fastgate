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

/// Files already held and room reserved for future writes are disjoint.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct UsagePart {
    pub occupied_bytes: u64,
    pub reserved_growth_bytes: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Usage {
    pub effective_bytes: Option<u64>,
    #[serde(flatten)]
    pub total: UsagePart,
    pub rust: UsagePart,
    pub recipes: UsagePart,
}

impl Usage {
    /// The same breakdown in queue, status and the Machine menu.
    pub fn describe(&self) -> String {
        use fastgate_base::format::bytes;
        let limit = self.effective_bytes.map_or_else(|| "unknown".into(), bytes);
        format!(
            "RAM cache {} of {limit} · {} reserved · Rust {} · recipes {}",
            bytes(self.total.occupied_bytes),
            bytes(self.total.reserved_growth_bytes),
            bytes(self.rust.occupied_bytes),
            bytes(self.recipes.occupied_bytes)
        )
    }
}

/// Space retained and allocated during a recipe step.
#[derive(Clone, Copy, Debug, Default)]
pub struct FolderUse {
    pub bytes: u64,
    pub written: u64,
    pub over: bool,
}

/// Bytes released by a single sweep, by type of cache entry.
#[derive(Debug, Default)]
pub struct Freed {
    pub rust: u64,
    pub recipes: u64,
}

impl Freed {
    pub fn total(&self) -> u64 {
        self.rust.saturating_add(self.recipes)
    }
}

/// A verified checkout's retained bytes and any extra room held for an active writer.
#[derive(Debug, serde::Serialize)]
pub struct Holding {
    /// The qualified recipe block. Absent for Rust.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub block: Option<String>,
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
    pub usage: Usage,
    pub checkouts: Vec<Holding>,
    pub tmpfs_total_bytes: u64,
    pub mount: &'static str,
    pub tmpfs_free_bytes: u64,
    pub recent_retained_bytes: Option<u64>,
    pub recent_peak_bytes: Option<u64>,
}

/// Summary of RAM cache activity for one run, including per-crate incremental note outcomes.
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
