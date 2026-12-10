//! The table of what each profile plans for each limit a request asks, under each guard.

use super::Ask;
use crate::capabilities::Refusal;
use crate::isolation::fake::Profile;
use crate::process::guard::Guard;

/// What `plan` must say for a profile, a limit and a guard: a refusal, or the level it plans.
pub(super) const MATRIX: [(Profile, Ask, Guard, Result<&str, Refusal>); 40] = {
    use Ask::*;
    use Guard::{Off, Required};
    use Profile::*;
    [
        (LinuxSystemd, Memory, Required, Ok("kernel")),
        (LinuxSystemd, Memory, Off, Ok("not-asked")),
        (LinuxSystemd, SoftLine, Required, Ok("kernel")),
        (LinuxSystemd, SoftLine, Off, Ok("kernel")),
        (LinuxSystemd, Swap, Required, Ok("kernel")),
        (LinuxSystemd, Swap, Off, Ok("not-asked")),
        (LinuxSystemd, Cpu, Required, Ok("kernel")),
        (LinuxSystemd, Cpu, Off, Ok("not-asked")),
        (LinuxSystemd, WriteCap, Required, Ok("policed")),
        (LinuxSystemd, WriteCap, Off, Ok("policed")),
        (LinuxGroup, Memory, Required, Err(Refusal::MemoryGuard)),
        (LinuxGroup, Memory, Off, Ok("not-asked")),
        (LinuxGroup, SoftLine, Required, Err(Refusal::SoftLine)),
        (LinuxGroup, SoftLine, Off, Err(Refusal::SoftLine)),
        (LinuxGroup, Swap, Required, Ok("absent")),
        (LinuxGroup, Swap, Off, Ok("not-asked")),
        (LinuxGroup, Cpu, Required, Ok("absent")),
        (LinuxGroup, Cpu, Off, Ok("not-asked")),
        (LinuxGroup, WriteCap, Required, Ok("policed")),
        (LinuxGroup, WriteCap, Off, Ok("policed")),
        (Windows, Memory, Required, Ok("kernel")),
        (Windows, Memory, Off, Ok("not-asked")),
        (Windows, SoftLine, Required, Ok("absent")),
        (Windows, SoftLine, Off, Ok("absent")),
        (Windows, Swap, Required, Ok("absent")),
        (Windows, Swap, Off, Ok("not-asked")),
        (Windows, Cpu, Required, Ok("kernel")),
        (Windows, Cpu, Off, Ok("not-asked")),
        (Windows, WriteCap, Required, Err(Refusal::WriteCap)),
        (Windows, WriteCap, Off, Err(Refusal::WriteCap)),
        (Macos, Memory, Required, Ok("policed")),
        (Macos, Memory, Off, Ok("not-asked")),
        (Macos, SoftLine, Required, Ok("absent")),
        (Macos, SoftLine, Off, Ok("absent")),
        (Macos, Swap, Required, Ok("absent")),
        (Macos, Swap, Off, Ok("not-asked")),
        (Macos, Cpu, Required, Ok("absent")),
        (Macos, Cpu, Off, Ok("not-asked")),
        (Macos, WriteCap, Required, Err(Refusal::WriteCap)),
        (Macos, WriteCap, Off, Err(Refusal::WriteCap)),
    ]
};
