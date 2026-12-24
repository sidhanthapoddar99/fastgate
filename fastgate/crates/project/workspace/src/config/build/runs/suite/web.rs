//! The own keys of Vitest, Jest and Bun, and the arguments each takes from fastgate alone.

use super::{Owned, Rules, SuiteTool};
use crate::config::keys::target::{TargetDef, WebRuntime};
use fastgate_diag::{Diagnostic, codes::config::BAD_VALUE};
mod files;

const RESULTS: &str = "fastgate reads the results through its own report";
const WIDTH: &str = "fastgate gives it the number of threads";
const WATCH: &str = "a run ends when its tests do";
const UPDATE: &str = "a run never writes the snapshots it compares with";
const SHARD: &str = "a target runs its whole suite";
const CHANGED: &str = "a target runs its whole suite; use `fastgate run --changed`";

pub(super) const VITEST: Rules = Rules {
    keys: &["cwd", "paths", "args", "executable", "launcher", "runtime"],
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
    keys: &["cwd", "paths", "args", "executable", "launcher"],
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
    keys: &[
        "cwd",
        "paths",
        "args",
        "executable",
        "launcher",
        "isolate",
        "test-files",
        "bunfig",
    ],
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

pub(super) fn vitest(def: &TargetDef, faults: &mut Vec<Diagnostic>) -> SuiteTool {
    if let Some(runtime) = &def.runtime
        && (def.executable.is_some() || !def.launcher.is_empty())
    {
        faults.push(runtime.diagnostic(
            &BAD_VALUE,
            "use `runtime` with the installed Vitest script, without `executable` or `launcher`",
        ));
    }
    SuiteTool::Vitest {
        runtime: def.runtime.as_ref().map_or(WebRuntime::Node, |v| v.value),
    }
}

pub(super) fn bun(def: &TargetDef, faults: &mut Vec<Diagnostic>) -> SuiteTool {
    if let Some(files) = &def.test_files {
        if !def.paths.is_empty() || def.launcher.iter().any(|word| word.value == "{args}") {
            faults.push(files.diagnostic(
                &BAD_VALUE,
                "use `test-files` without `paths` or a project driver",
            ));
        }
        if let Err(why) = files.value.matcher() {
            faults.push(files.diagnostic(&BAD_VALUE, why));
        }
    }
    if let Some(config) = &def.bunfig {
        if !fastgate_base::path::checkout_label(&config.value)
            || fastgate_base::forbidden(std::path::Path::new(&config.value))
        {
            faults.push(config.diagnostic(
                &BAD_VALUE,
                "bunfig must name a project file relative to cwd",
            ));
        }
        if def.launcher.iter().any(|word| word.value == "{args}")
            || def
                .args
                .iter()
                .any(|arg| arg.value == "--config" || arg.value.starts_with("--config="))
        {
            faults.push(config.diagnostic(
                &BAD_VALUE,
                "use bunfig without a driver or a second --config",
            ));
        }
    }
    SuiteTool::Bun {
        bunfig: def.bunfig.as_ref().map(|key| key.value.clone()),
        isolate: def.isolate.as_ref().is_none_or(|isolate| isolate.value),
        files: def.test_files.as_ref().map(|key| key.value.clone()),
    }
}
