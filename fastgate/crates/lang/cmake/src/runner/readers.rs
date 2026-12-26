//! Validates a CMake test group's `data-readers` against the listed CTest tests and counted files.

use crate::changes::walk;
use crate::listing::Tests;
use fastgate_diag::{Diagnostic, codes::select::DATA_READER_MISSING};
use fastgate_run::contract::RunCtx;
use fastgate_workspace::config::CDataReaders;
use fastgate_workspace::git::Repo;
use std::path::Path;

/// Returns `FG4015` errors for any unknown CTest test name or unmatched glob in `readers`.
pub(super) fn check(ctx: &RunCtx<'_>, tests: &Tests, readers: &CDataReaders) -> Vec<Diagnostic> {
    let mut faults = Vec::new();
    for (glob, list) in readers.entries() {
        for reader in list {
            if !tests.has_name(&reader.test) {
                let why = format!(
                    "target `{}`: `data-readers` glob `{}` names test `{}`, which CTest does \
                     not list",
                    ctx.target, glob.glob, reader.test
                );
                faults.push(Diagnostic::error(&DATA_READER_MISSING, why).at(reader.source.clone()));
            }
        }
    }
    if let Some(counted) = ctx
        .programs
        .and_then(|programs| programs.counted.as_deref())
    {
        faults.extend(readers.unmatched(counted.keys().map(String::as_str)));
    } else {
        let files = fallback_files(ctx.root);
        faults.extend(readers.unmatched(files.iter().map(String::as_str)));
    }
    faults
}

/// Files under `root` when the target has no counted map (e.g., `--no-reuse` or non-Linux).
fn fallback_files(root: &Path) -> Vec<String> {
    if let Ok(repo) = Repo::open(root)
        && let Ok(files) = repo.files()
    {
        return files;
    }
    let mut files = Vec::new();
    let _ = walk(root, &mut |path, _| {
        if let Ok(rel) = path.strip_prefix(root) {
            let parts: Option<Vec<&str>> = rel.iter().map(|part| part.to_str()).collect();
            if let Some(parts) = parts {
                files.push(parts.join("/"));
            }
        }
    });
    files
}
