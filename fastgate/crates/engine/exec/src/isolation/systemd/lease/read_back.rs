//! The limits a slice holds, read back from the files its cgroup reports, never from the ask.

use super::read_memory_limit;
use std::path::Path;

/// The limits a lease's slice at `dir` holds, read back against what it asked: a memory cap of
/// `memory` bytes with swap off, and a CPU weight of `weight`. A limit that reads back other than
/// asked, or cannot be read, is unverified.
pub fn applied(dir: &Path, memory: u64, weight: u32) -> crate::capabilities::Applied {
    read_back(
        dir,
        &Asked {
            memory: Some(memory),
            memory_high: None,
            swap_off: true,
            weight: Some(weight),
        },
    )
}

/// What a slice was asked to hold, for [`read_back`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Asked {
    pub memory: Option<u64>,
    pub memory_high: Option<u64>,
    pub swap_off: bool,
    pub weight: Option<u32>,
}

/// The limits the cgroup at `dir` holds, each read back from its own file against what was asked:
/// `memory.max` at most the asked cap, `memory.high` at the asked line, `memory.swap.max` at 0 and
/// `cpu.weight` at the asked weight. A limit not asked is not read; one that reads back other than
/// asked, or cannot be read, as when the manager does not delegate its controller, is unverified.
pub fn read_back(dir: &Path, asked: &Asked) -> crate::capabilities::Applied {
    use crate::capabilities::{Applied, Limit, NotApplied};
    fn held<T>(asked: Option<T>, read: impl FnOnce(&T) -> Result<T, String>) -> Limit<T> {
        let Some(value) = asked else {
            return Limit::NotAsked;
        };
        match read(&value) {
            Ok(read) => Limit::Kernel(read),
            Err(why) => Limit::NotApplied {
                asked: value,
                why: NotApplied::Unverified { why },
            },
        }
    }
    let file = |name: &str| dir.join(name).display().to_string();
    Applied {
        memory: held(asked.memory, |&memory| {
            let max = read_memory_limit(dir, "memory.max")?;
            (0 < max && max <= memory)
                .then_some(max)
                .ok_or_else(|| format!("{} reads {max}, not at most {memory}", file("memory.max")))
        }),
        memory_soft: held(asked.memory_high, |&high| {
            let read = read_memory_limit(dir, "memory.high")?;
            (read == high)
                .then_some(read)
                .ok_or_else(|| format!("{} reads {read}, not {high}", file("memory.high")))
        }),
        swap_off: held(asked.swap_off.then_some(()), |()| {
            let swap = read_memory_limit(dir, "memory.swap.max")?;
            (swap == 0)
                .then_some(())
                .ok_or_else(|| format!("{} reads {swap}, not 0", file("memory.swap.max")))
        }),
        cpu_weight: held(
            asked
                .weight
                .map(|weight| u16::try_from(weight).unwrap_or(u16::MAX)),
            |&weight| {
                let read = read_memory_limit(dir, "cpu.weight")?;
                (read == u64::from(weight))
                    .then_some(weight)
                    .ok_or_else(|| format!("{} reads {read}, not {weight}", file("cpu.weight")))
            },
        ),
        ..Applied::not_asked()
    }
}
