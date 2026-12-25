//! CMake's own keys. `args` are CTest's words, for its listing and its run alike.

use super::{Owned, Rules, SuiteTool, resolved, strings, word};
use crate::config::build::paths::Paths;
use crate::config::keys::target::TargetDef;
use fastgate_diag::{Diagnostic, codes::config::BAD_VALUE};
use std::path::Path;

/// It reads no `cwd`: `source` says where the project is, and CTest runs each test in the folder
/// the test names.
pub(super) const RULES: Rules = Rules {
    keys: &[
        "args",
        "source",
        "preset",
        "profile",
        "configure",
        "share-compiles",
    ],
    owned: &[
        Owned {
            flags: &["--repeat"],
            why: "a test that passes on a second try would count as passed",
        },
        Owned {
            flags: &["--rerun-failed"],
            why: "a target runs its whole suite",
        },
        Owned {
            flags: &["--show-only", "-N", "--output-junit", "--test-dir"],
            why: "fastgate lists the tests of its own build and reads their results itself",
        },
        Owned {
            flags: &["--tests-information", "-I"],
            why: "fastgate picks tests by their number itself",
        },
    ],
};

/// The configure words that name a folder. Each is also read with its folder joined on.
const FOLDERS: [&str; 2] = ["-B", "-S"];

pub(super) fn tool(
    def: &TargetDef,
    paths: &Paths<'_>,
    faults: &mut Vec<Diagnostic>,
) -> Option<SuiteTool> {
    let source = match &def.source {
        Some(key) => {
            let folder = resolved(key, paths.runner_path(key, false), faults)?;
            if Path::new(&folder).is_absolute() {
                faults.push(key.diagnostic(&BAD_VALUE, "the folder must be inside the project"));
            }
            folder
        }
        None => ".".to_owned(),
    };
    for word in &def.configure {
        if let Some(flag) = FOLDERS.iter().find(|flag| word.value.starts_with(**flag)) {
            faults.push(word.diagnostic(
                &BAD_VALUE,
                format!("`{flag}` is fastgate's own argument: it builds in a folder of its own, and `source` names the project's"),
            ));
        }
    }
    Some(SuiteTool::Cmake {
        source,
        preset: (def.preset.as_ref()).map(|key| word(key, "a preset", faults)),
        build_type: (def.profile.as_ref()).map(|key| word(key, "a build type", faults)),
        configure: strings(&def.configure),
        reads: strings(&def.configure_reads),
        looks: strings(&def.configure_looks),
        share_compiles: def.share_compiles.as_ref().is_none_or(|share| share.value),
    })
}
