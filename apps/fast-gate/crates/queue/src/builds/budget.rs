use crate::{Limits, machine::Machine};
use fast_gate_config::global::Builds;

const GIB: u64 = 1 << 30;

/// The machine-wide ceiling for retained targets and reserved cache growth. Live admission,
/// writer memory limits and verified tmpfs capacity still govern each claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Budget {
    Configured(u64),
    MachineDefault(u64),
}

impl Budget {
    pub fn resolve(
        config: &Builds,
        limits: Limits,
        machine: &Machine,
    ) -> fast_gate_diag::Result<Self> {
        let total = machine.memory_total;
        if let Some(explicit) = config.budget_bytes(total)? {
            return Ok(Self::Configured(explicit));
        }
        let keep = limits
            .reserve_memory
            .of(total)
            .max(limits.memory_floor.of(total));
        let automatic = (total / 8).min(total.saturating_sub(keep));
        Ok(Self::MachineDefault(automatic / GIB * GIB))
    }

    pub fn bytes(self) -> u64 {
        match self {
            Self::Configured(bytes) | Self::MachineDefault(bytes) => bytes,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fast_gate_config::{amount::Amount, global::Reserve};

    #[test]
    fn the_automatic_ceiling_leaves_whichever_memory_guard_keeps_more() {
        let machine = Machine::fixed(32, 123 * GIB, 40 * GIB);
        let mut limits = Limits::from_config(&Reserve::default()).unwrap();
        let builds = Builds::default();
        let resolve = |limits| Budget::resolve(&builds, limits, &machine).unwrap();
        assert_eq!(resolve(limits), Budget::MachineDefault(15 * GIB));
        limits.reserve_memory = Amount::Count(115 * GIB);
        assert_eq!(resolve(limits), Budget::MachineDefault(8 * GIB));
        limits.memory_floor = Amount::Count(120 * GIB + GIB / 2);
        assert_eq!(resolve(limits), Budget::MachineDefault(2 * GIB));
        limits.memory_floor = Amount::Count(123 * GIB);
        assert_eq!(resolve(limits), Budget::MachineDefault(0));
    }
}
