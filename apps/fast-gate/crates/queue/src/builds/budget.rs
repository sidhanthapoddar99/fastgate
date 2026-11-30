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
            .reserve_bytes(total)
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
    fn four_cpus_and_eight_gib_leave_room_for_one_cold_suite_and_ram_builds() {
        let machine = Machine::fixed(4, 8 * GIB, 8 * GIB);
        let limits = Limits::from_config(&Reserve::default()).unwrap();
        let budget = limits.budget(&machine).unwrap();
        assert_eq!((budget.reserve_threads, budget.threads), (1, 3));
        assert_eq!(budget.reserve_memory, (8 * GIB).div_ceil(5));
        assert_eq!(budget.floor, GIB + GIB / 2);
        assert_eq!(budget.memory, 8 * GIB - budget.reserve_memory);
        let (threads, memory) =
            crate::schedule::most(&budget, &machine, crate::Class::Suite, Default::default());
        assert_eq!(threads, 2);
        assert_eq!(memory / (4 * GIB), 1);
        let builds = Budget::resolve(&Builds::default(), limits, &machine).unwrap();
        assert_eq!(builds, Budget::MachineDefault(GIB));
        assert!(memory - builds.bytes() >= 4 * GIB);
    }

    #[test]
    fn the_automatic_ceiling_leaves_whichever_memory_guard_keeps_more() {
        let machine = Machine::fixed(32, 123 * GIB, 40 * GIB);
        let mut limits = Limits::from_config(&Reserve::default()).unwrap();
        let builds = Builds::default();
        let resolve = |limits| Budget::resolve(&builds, limits, &machine).unwrap();
        assert_eq!(resolve(limits), Budget::MachineDefault(15 * GIB));
        limits.reserve_memory = Some(Amount::Count(115 * GIB));
        assert_eq!(resolve(limits), Budget::MachineDefault(8 * GIB));
        limits.memory_floor = Amount::Count(120 * GIB + GIB / 2);
        assert_eq!(resolve(limits), Budget::MachineDefault(2 * GIB));
        limits.memory_floor = Amount::Count(123 * GIB);
        assert_eq!(resolve(limits), Budget::MachineDefault(0));
    }
}
