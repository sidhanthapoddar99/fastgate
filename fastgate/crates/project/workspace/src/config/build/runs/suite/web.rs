//! The own keys of Vitest, Jest and Bun, and the arguments each takes from fastgate alone.

use super::{Owned, Rules, SuiteTool};
use crate::config::keys::target::TargetDef;

const RESULTS: &str = "fastgate reads the results through its own report";
const WIDTH: &str = "set `threads` on the target";
const WATCH: &str = "a run ends when its tests do";
const UPDATE: &str = "a run never writes the snapshots it compares with";
const SHARD: &str = "a target runs its whole suite";
const CHANGED: &str = "a target runs its whole suite; use `fastgate run --changed`";

pub(super) const VITEST: Rules = Rules {
    keys: &["cwd", "paths", "args", "executable", "launcher"],
    owned: &[
        Owned {
            flags: &[
                "--reporter",
                "--reporters",
                "--outputFile",
                "--mergeReports",
            ],
            why: RESULTS,
        },
        Owned {
            flags: &["--maxWorkers"],
            why: WIDTH,
        },
        Owned {
            flags: &["--watch", "-w"],
            why: WATCH,
        },
        Owned {
            flags: &["--update", "-u"],
            why: UPDATE,
        },
        Owned {
            flags: &["--allowOnly"],
            why: "a forgotten `.only` would leave the other tests out",
        },
        Owned {
            flags: &["--shard"],
            why: SHARD,
        },
        Owned {
            flags: &["--changed", "--sinceLastRun", "--lastFailed"],
            why: CHANGED,
        },
    ],
};

pub(super) const JEST: Rules = Rules {
    keys: VITEST.keys,
    owned: &[
        Owned {
            flags: &["--reporters", "--outputFile"],
            why: RESULTS,
        },
        Owned {
            flags: &["--maxWorkers", "-w", "--runInBand", "-i"],
            why: WIDTH,
        },
        Owned {
            flags: &["--watch", "--watchAll"],
            why: WATCH,
        },
        Owned {
            flags: &["--updateSnapshot", "-u"],
            why: UPDATE,
        },
        Owned {
            flags: &["--shard"],
            why: SHARD,
        },
        Owned {
            flags: &[
                "--changedSince",
                "--onlyChanged",
                "-o",
                "--lastCommit",
                "--onlyFailures",
                "-f",
                "--findRelatedTests",
            ],
            why: CHANGED,
        },
    ],
};

pub(super) const BUN: Rules = Rules {
    keys: &["cwd", "paths", "args", "executable", "launcher", "isolate"],
    owned: &[
        Owned {
            flags: &["--reporter", "--reporter-outfile", "--only-failures"],
            why: RESULTS,
        },
        Owned {
            flags: &["--parallel"],
            why: WIDTH,
        },
        Owned {
            flags: &["--watch"],
            why: WATCH,
        },
        Owned {
            flags: &["--update-snapshots", "-u"],
            why: UPDATE,
        },
        Owned {
            flags: &["--shard"],
            why: SHARD,
        },
        Owned {
            flags: &["--changed"],
            why: CHANGED,
        },
    ],
};

pub(super) fn bun(def: &TargetDef) -> SuiteTool {
    SuiteTool::Bun {
        isolate: def.isolate.as_ref().is_none_or(|isolate| isolate.value),
    }
}
