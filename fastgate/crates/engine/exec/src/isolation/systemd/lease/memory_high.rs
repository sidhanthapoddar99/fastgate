//! The memory-pressure policy verified before an owned launcher starts its payload.

use super::{read_memory_field, read_memory_limit};
use std::path::Path;

pub use crate::isolation::outcome::MemoryHigh;

impl MemoryHigh {
    /// systemd expects `u64::MAX` for an unlimited high watermark.
    pub(super) fn property(self, hard: u64) -> u64 {
        match self {
            Self::Unlimited => u64::MAX,
            Self::Gate => {
                let page = rustix::param::page_size() as u64;
                let hard = hard / page * page;
                let high = hard - hard.div_ceil(10);
                high / page * page
            }
        }
    }

    /// The policy that the slice at `dir` was made with.
    pub(super) fn of(dir: &Path) -> Result<Self, String> {
        let line = read_memory_field(dir, "memory.high")?;
        Ok(match line.trim() {
            "max" => Self::Unlimited,
            _ => Self::Gate,
        })
    }

    pub(super) fn verify(self, dir: &Path) -> Result<(), String> {
        let actual = read_memory_field(dir, "memory.high")?;
        let actual = actual.trim();
        let expected = match self {
            Self::Unlimited => "max".to_owned(),
            Self::Gate => self
                .property(read_memory_limit(dir, "memory.max")?)
                .to_string(),
        };
        if actual != expected || expected == "0" {
            return Err(format!(
                "{} has memory.high {actual}, expected {expected}",
                dir.display()
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::MemoryHigh;

    #[test]
    fn the_gate_watermark_is_rounded_down_from_ninety_percent_of_the_hard_cap() {
        let page = rustix::param::page_size() as u64;
        assert_eq!(MemoryHigh::Gate.property(10 * page + page / 2), 9 * page);
        assert_eq!(MemoryHigh::Gate.property(9 * page), 8 * page);
        assert_eq!(MemoryHigh::Unlimited.property(10 * page), u64::MAX);
        assert!(MemoryHigh::Gate.property(u64::MAX) < u64::MAX);
    }
}
