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
