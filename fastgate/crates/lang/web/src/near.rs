//! The web tools' part of starting the test files nearest the run's change first: which files to
//! place, the scan of their imports, and the rank each one gets. The thread, its answer file and the
//! steps themselves are `fastgate_workspace::near`'s; the tool's own sequencer reads the answer.
//!
//! A file whose case failed on fastgate's last run of it ranks 0, ahead of every near file, so a
//! failure that is still there shows first, as the tools' own orders have it. A near file ranks one
//! more than its steps. A file the answer does not name keeps the tool's order.

use crate::install::folders;
use fastgate_run::contract::CasePriority;
use fastgate_workspace::imports::{Sources, js};
use fastgate_workspace::near::{Near, Steps, placed};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The endings of a code file that a test tool runs.
const CODE: [&str; 8] = [".js", ".jsx", ".ts", ".tsx", ".mjs", ".cjs", ".mts", ".cts"];
/// The files that hold Jest's settings, besides `package.json`.
const JEST_CONFIGS: [&str; 7] = [
    "jest.config.js",
    "jest.config.ts",
    "jest.config.mjs",
    "jest.config.cjs",
    "jest.config.mts",
    "jest.config.cts",
    "jest.config.json",
];

/// Whether a path is named as Vitest and Jest name a test file by default: `.test.` or `.spec.`
/// before a code ending, or any code file in a `__tests__` folder.
pub(crate) fn is_test_file(path: &str) -> bool {
    let Some(stem) = CODE.iter().find_map(|end| path.strip_suffix(end)) else {
        return false;
    };
    let name = stem.rsplit('/').next().unwrap_or(stem);
    let marked = [".test", ".spec"].iter().any(|mark| name.ends_with(mark));
    marked || path.split('/').any(|part| part == "__tests__")
}

/// Starts the scan beside the run. `changed` and `history` are the run's. Its answer goes to
/// `file`, and dropping what this gives closes that file.
pub(crate) fn start(
    root: &Path,
    changed: &[String],
    history: &[CasePriority],
    file: PathBuf,
) -> Near {
    let changed = changed.to_vec();
    let failed: Vec<String> = (history.iter())
        .filter(|case| case.last_failed)
        .map(|case| case.case.0.clone())
        .collect();
    Near::start(root.to_owned(), js::reads, file, move |mut sources| {
        let tests = sources.files.keys().filter(|path| is_test_file(path));
        let new = changed.iter().filter(|path| is_test_file(path));
        sources.tests = tests.chain(new).cloned().collect();
        ranks(&sources, &changed, &failed)
    })
}

/// The rank of each test file of `sources` that failed last time or that the change reaches.
pub(crate) fn ranks(sources: &Sources<'_>, changed: &[String], failed: &[String]) -> Steps {
    let reach = js::scan(sources, false);
    let near = placed(&reach, &sources.tests, changed);
    let mut ranks: Steps = near
        .into_iter()
        .map(|(file, steps)| (file, steps + 1))
        .collect();
    for file in failed_files(&sources.tests, failed) {
        ranks.insert(file, 0);
    }
    ranks
}

/// The test files that hold one of the `failed` cases. A case's ID starts with its file and a
/// space, and a file's name may hold a space too, so each file is matched whole.
fn failed_files(tests: &BTreeSet<String>, failed: &[String]) -> BTreeSet<String> {
    let holds = |test: &String, id: &String| {
        (id.strip_prefix(test.as_str()))
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
    };
    let of = |test: &&String| failed.iter().any(|id| holds(test, id));
    tests.iter().filter(of).cloned().collect()
}

/// Whether the project names its own Jest sequencer, in its arguments or in a config Jest may
/// read. A mention anywhere counts, so a project's own order is never replaced.
pub(crate) fn own_jest_sequencer(root: &Path, cwd: &Path, args: &[String]) -> bool {
    const WORD: &str = "testSequencer";
    let mentions =
        |path: &Path| std::fs::read_to_string(path).is_ok_and(|text| text.contains(WORD));
    if args.iter().any(|arg| arg.contains(WORD)) {
        return true;
    }
    let named = args
        .iter()
        .enumerate()
        .filter_map(|(at, arg)| match arg.as_str() {
            "--config" | "-c" => args.get(at + 1).map(String::as_str),
            _ => arg.strip_prefix("--config="),
        });
    if named.map(|path| cwd.join(path)).any(|path| mentions(&path)) {
        return true;
    }
    let configs = JEST_CONFIGS.iter().chain(&["package.json"]);
    folders(root, cwd).any(|folder| configs.clone().any(|name| mentions(&folder.join(name))))
}

#[cfg(test)]
mod tests;
