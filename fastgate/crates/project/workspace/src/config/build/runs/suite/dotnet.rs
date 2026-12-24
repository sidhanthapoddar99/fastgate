//! .NET's own keys, and the arguments `dotnet test` takes from fastgate alone.

use super::{Owned, Rules, SuiteTool, resolved, word};
use crate::config::build::paths::Paths;
use crate::config::keys::target::TargetDef;
use fastgate_diag::Diagnostic;

pub(super) const RULES: Rules = Rules {
    keys: &["cwd", "args", "project-file", "profile"],
    owned: &[
        Owned {
            flags: &[
                "--logger",
                "-l",
                "--results-directory",
                "--report-trx",
                "--report-trx-filename",
                "--report-xunit-trx",
                "--report-xunit-trx-filename",
            ],
            why: "fastgate reads the results through its own report",
        },
        Owned {
            flags: &[
                "--maxcpucount",
                "-maxcpucount",
                "-m",
                "--max-parallel-test-modules",
            ],
            why: "fastgate gives it the number of threads",
        },
        Owned {
            flags: &["--configuration", "-c"],
            why: "set `profile` on the target",
        },
        Owned {
            flags: &["--solution", "--project", "--test-modules"],
            why: "set `project-file` on the target",
        },
        Owned {
            flags: &[
                "--filter",
                "--filter-class",
                "--filter-method",
                "--filter-namespace",
                "--filter-not-class",
                "--filter-not-method",
                "--filter-not-namespace",
                "--filter-not-trait",
                "--filter-query",
                "--filter-trait",
                "--filter-uid",
                "--treenode-filter",
                "--list-tests",
                "-t",
            ],
            why: "a target runs its whole suite; use `fastgate run --case`",
        },
        Owned {
            flags: &["--no-build", "--no-restore"],
            why: "a run never tests what an older build left",
        },
        Owned {
            flags: &["--nodeReuse", "-nodeReuse", "-nr"],
            why: "a run leaves no build server behind",
        },
        Owned {
            flags: &["--retry-failed-tests", "--ignore-exit-code"],
            why: "a test that fails once is a failure",
        },
    ],
};

pub(super) fn tool(
    def: &TargetDef,
    paths: &Paths<'_>,
    faults: &mut Vec<Diagnostic>,
) -> Option<SuiteTool> {
    let project = match &def.project_file {
        Some(key) => Some(resolved(
            key,
            paths.runner_path(key, def.cwd.is_some()),
            faults,
        )?),
        None => None,
    };
    Some(SuiteTool::Dotnet {
        project,
        configuration: (def.profile.as_ref()).map(|key| word(key, "a configuration", faults)),
    })
}
