use fastgate_workspace::config::global::Builds;

/// The machine-wide ceiling for retained targets and reserved cache growth. Live admission,
/// writer memory limits and verified tmpfs capacity still govern each claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Budget {
    Configured(u64),
    Unconfigured,
}

impl Budget {
    pub fn resolve(config: &Builds, memory_total: u64) -> fastgate_diag::Result<Self> {
        Ok(config
            .budget_bytes(memory_total)?
            .map_or(Self::Unconfigured, Self::Configured))
    }

    pub fn bytes(self) -> u64 {
        match self {
            Self::Configured(bytes) => bytes,
            Self::Unconfigured => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ram_building_is_opt_in_even_when_the_machine_has_room() {
        let budget = Budget::resolve(&Builds::default(), 64 << 30).unwrap();
        assert_eq!(budget, Budget::Unconfigured);
        assert_eq!(budget.bytes(), 0);
    }
}
