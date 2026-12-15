//! An explicit reads promise may narrow one native suite. The import scan can only add
//! inputs or make the whole checkout count again.

use fastgate_cache::{declared::Listing, files::Kind};
use fastgate_diag::{Diagnostic, codes::select::READS_TABLE_BAD};
use fastgate_reuse::table::{Language, Table};
use fastgate_workspace::{
    config::{Loaded, Suite, SuiteTool},
    imports::{Sources, suite::Suite as Scan},
};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

pub(super) fn language(suite: &Suite) -> Option<Language> {
    match suite.tool {
        SuiteTool::Pytest { .. } => Some(Language::Python),
        SuiteTool::Bun { .. } | SuiteTool::Vitest | SuiteTool::Jest => Some(Language::Web),
        _ => None,
    }
}

/// Reject a name that cannot make a promise for a target in this section.
pub fn check_suite_reads(loaded: &Loaded, table: &Table) -> Vec<Diagnostic> {
    let mut faults = Vec::new();
    for section in [Language::Python, Language::Web] {
        let Some(entries) = table.section(section) else {
            continue;
        };
        for entry in entries.entries() {
            let Some(name) = entry.program.package() else {
                continue;
            };
            let run = loaded.config.runs.get(name);
            if run.and_then(|run| run.kind.suite()).and_then(language) != Some(section) {
                let cause = format!("no target `{name}` of the language `{}`", section.name());
                faults.push(Diagnostic::error(&READS_TABLE_BAD, cause).at(entry.source.clone()));
            }
        }
    }
    faults
}

/// A scan never follows links, reads private files, or mixes sources from two snapshots.
/// A project below the checkout root cannot account for imports from above it.
pub(super) fn inputs(
    suite: &Suite,
    listing: &Listing<'_>,
    env: &BTreeMap<String, String>,
) -> Option<Vec<PathBuf>> {
    let scan = match language(suite)? {
        Language::Python => Scan::Python,
        Language::Web => Scan::Web,
        _ => return None,
    };
    let root = listing.root();
    if root != listing.files().root() || !standard(suite, env) {
        return None;
    }
    let bytes = contents(scan, listing)?;
    let sources = Sources {
        files: listing
            .inventory()
            .iter()
            .map(|path| (path.clone(), bytes.get(path).map(Vec::as_slice)))
            .collect(),
        tests: listing
            .inventory()
            .iter()
            .filter(|path| scan.test(path))
            .cloned()
            .collect(),
        ..Sources::default()
    };
    Some(
        scan.inputs(&sources)?
            .into_iter()
            .map(|path| root.join(path))
            .collect(),
    )
}

/// Read at most 1 MiB per file and 32 MiB per checkout. A scan that would need
/// more memory, or cannot verify a file against the listing, narrows nothing.
fn contents<'a>(scan: Scan, listing: &'a Listing<'_>) -> Option<BTreeMap<&'a String, Vec<u8>>> {
    let root = listing.root();
    let mut bytes = BTreeMap::new();
    let mut remaining = 32 << 20;
    for path in listing.inventory() {
        let state = listing.files().file(Path::new(path))?;
        if state.kind == Kind::Link {
            return None;
        }
        if scan.reads(path) {
            if state.kind != Kind::File || fastgate_base::forbidden(Path::new(path)) {
                return None;
            }
            let content =
                fastgate_base::fs::regular::read(&root.join(path), remaining.min(1 << 20))
                    .ok()??;
            if Sha256::digest(&content)[..] != state.digest {
                return None;
            }
            remaining -= content.len();
            bytes.insert(path, content);
        }
    }
    Some(bytes)
}

/// A launcher, custom collection, or a preload can add arbitrary code to the suite.
fn standard(suite: &Suite, env: &BTreeMap<String, String>) -> bool {
    let custom = [
        "NODE_OPTIONS",
        "NODE_PATH",
        "BUN_OPTIONS",
        "BUN_CONFIG",
        "PYTEST_ADDOPTS",
        "PYTEST_PLUGINS",
        "PYTHONPATH",
        "PYTHONSTARTUP",
    ];
    suite.launcher.is_empty()
        && suite.args.is_empty()
        && suite.paths.is_empty()
        && (suite.executable.is_none() || matches!(suite.tool, SuiteTool::Pytest { .. }))
        && !env.iter().any(|(key, value)| {
            !value.is_empty() && custom.iter().any(|name| name.eq_ignore_ascii_case(key))
        })
}
