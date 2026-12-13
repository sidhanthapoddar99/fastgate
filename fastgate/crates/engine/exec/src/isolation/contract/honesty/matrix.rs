//! The table of the level each profile holds each limit at, and when a request for it is refused.

use super::Ask;
use crate::capabilities::Refusal;
use crate::isolation::fake::Profile;

/// For a profile and a limit: the level its host declares and a unit reads back, and what `plan`
/// refuses under a required guard and with the guard off.
pub(super) const MATRIX: [(Profile, Ask, &str, [Option<Refusal>; 2]); 20] = {
    use Ask::*;
    use Profile::*;
    const RUNS: [Option<Refusal>; 2] = [None, None];
    const UNGUARDED: [Option<Refusal>; 2] = [Some(Refusal::MemoryGuard), None];
    const NO_LINE: [Option<Refusal>; 2] = [Some(Refusal::SoftLine); 2];
    const NO_CAP: [Option<Refusal>; 2] = [Some(Refusal::WriteCap); 2];
    [
        (LinuxSystemd, Memory, "kernel", RUNS),
        (LinuxSystemd, SoftLine, "kernel", RUNS),
        (LinuxSystemd, Swap, "kernel", RUNS),
        (LinuxSystemd, Cpu, "kernel", RUNS),
        (LinuxSystemd, WriteCap, "policed", RUNS),
        (LinuxGroup, Memory, "absent", UNGUARDED),
        (LinuxGroup, SoftLine, "absent", NO_LINE),
        (LinuxGroup, Swap, "absent", RUNS),
        (LinuxGroup, Cpu, "absent", RUNS),
        (LinuxGroup, WriteCap, "policed", RUNS),
        (Windows, Memory, "kernel", RUNS),
        (Windows, SoftLine, "absent", RUNS),
        (Windows, Swap, "absent", RUNS),
        (Windows, Cpu, "kernel", RUNS),
        (Windows, WriteCap, "absent", NO_CAP),
        (Macos, Memory, "policed", RUNS),
        (Macos, SoftLine, "absent", RUNS),
        (Macos, Swap, "absent", RUNS),
        (Macos, Cpu, "absent", RUNS),
        (Macos, WriteCap, "absent", NO_CAP),
    ]
};
