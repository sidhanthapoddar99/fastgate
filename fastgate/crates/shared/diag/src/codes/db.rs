//! Codes for the servers that tests take: `FG7000` to `FG7999`. Add each new code to `ALL`. The ids up
//! to `FG7022` are retired.

use crate::{Code, ExitClass};

pub const NO_WORKER_ROOM: Code = Code {
    id: "FG7023",
    exit: ExitClass::CouldNotRun,
    title: "the servers of a pytest suite's workers do not fit in the run",
    explain: "A pytest suite whose workers each have a server of their own needs all of its \
smallest set at once, before its first case starts: two servers with their memory, or the `min` of \
its resource file's `copies`. That is more memory than this run may ever have: the machine minus \
what `reserve` in `~/.fastgate/fastgate.yaml` keeps free, or less when `--max-memory` says so. The \
cause names both amounts, and nothing was started. Make `reserve.memory` there smaller, or give \
each server less memory with `resources.container-memory` there. The `copies` of a service can \
also have a lower `min`. Several such suites in one run each need their own servers, so running \
fewer of them at once also helps.",
    next: Some("fastgate queue"),
};

pub const ALL: &[&Code] = &[&NO_WORKER_ROOM];
