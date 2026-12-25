//! An explicit reads promise may narrow one native suite. The import scan can only add
//! inputs or make the whole checkout count again.

use fastgate_cache::{Unkeyable, declared::Listing, files::Kind};
use fastgate_diag::{Diagnostic, codes::select::READS_TABLE_BAD};
use fastgate_reuse::table::{Language, Table};
use fastgate_workspace::{
    config::{Loaded, Run, Suite, SuiteTool},
    imports::{Sources, suite::Suite as Scan},
};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::{Path, PathBuf},
};

pub(super) fn language(suite: &Suite) -> Option<Language> {
    match suite.tool {
        SuiteTool::Pytest { .. } => Some(Language::Python),
        SuiteTool::Bun { .. } | SuiteTool::Vitest { .. } | SuiteTool::Jest => Some(Language::Web),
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

/// Give the runner exactly the filenames this snapshot counted. Test files
/// are inputs even if a project's optional reads map leaves one out.
pub(super) fn selected(
    run: &Run,
    listing: &Listing<'_>,
    files: &mut Vec<PathBuf>,
    facts: &mut Vec<(String, String)>,
) -> Result<Option<Vec<String>>, Unkeyable> {
    let Some(SuiteTool::Bun {
        files: Some(spec), ..
    }) = run.kind.suite().map(|s| &s.tool)
    else {
        return Ok(None);
    };
    let root = listing.root();
    let cwd = run.cwd.as_deref().unwrap_or(root);
    let selected = spec
        .select(root, cwd, listing.inventory())
        .map_err(Unkeyable::new)?;
    let directory = spec.directory(root, cwd);
    files.extend(selected.iter().map(|name| directory.join(name)));
    let digest = Sha256::digest(selected.join("\0"));
    facts.push(("test files".into(), fastgate_base::hex::encode(digest)));
    Ok(Some(selected))
}

impl super::Run<'_> {
    pub(crate) fn test_files(&self, name: &str) -> Option<&[String]> {
        self.pending.get(name)?.before.test_files.as_deref()
    }

    /// Whether the look at the target found that its `wrap` starts fastgate's own program on the
    /// files of this run, or `None` when no look asked.
    pub(crate) fn leads_back(&self, name: &str) -> Option<bool> {
        if let Some(pending) = self.pending.get(name) {
            return Some(pending.before.leads_back);
        }
        let run = self.loaded.config.runs.get(name)?;
        let cwd = run.cwd.as_deref().unwrap_or(&self.loaded.root);
        self.answers.refused_wrap(&run.wrap, cwd).then_some(false)
    }
}

/// A scan never follows links, reads private files, or mixes sources from two snapshots.
/// A project below the checkout root cannot account for imports from above it. `alone` asks which
/// files a look for the target alone reads, or gives nothing for a target that counts every file.
pub(super) fn inputs<A: Fn(&str) -> bool>(
    run: &Run,
    (listing, alone): (&Listing<'_>, impl FnOnce() -> Result<Option<A>, Unkeyable>),
    env: &[(OsString, OsString)],
    python: Option<&Path>,
) -> Option<Vec<PathBuf>> {
    let suite = run.kind.suite()?;
    let scan = match language(suite)? {
        Language::Python => Scan::Python,
        Language::Web => Scan::Web,
        _ => return None,
    };
    let root = listing.root();
    if root != listing.files().root()
        || run.cwd.as_deref().is_some_and(|cwd| cwd != root)
        || !standard(suite, env)
        || !scan.may_scan(listing.inventory().iter())
        || !plain_parents(root, scan)
    {
        return None;
    }
    if matches!(scan, Scan::Python)
        && !listing
            .files()
            .plain_pytest(python?, super::snapshot::until())
    {
        return None;
    }
    let alone = alone().ok()?;
    let read = |path: &str| alone.as_ref().is_none_or(|alone| alone(path));
    let bytes = contents(scan, listing, &read)?;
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
/// more memory, or cannot verify a file against the listing, narrows nothing, whatever the
/// listing holds for the targets beside this one.
fn contents<'a>(
    scan: Scan,
    listing: &'a Listing<'_>,
    read: &dyn Fn(&str) -> bool,
) -> Option<BTreeMap<&'a String, Vec<u8>>> {
    let root = listing.root();
    let mut bytes = BTreeMap::new();
    let mut remaining = 32 << 20;
    for path in listing.inventory() {
        if scan.reads(path) {
            let state = listing
                .files()
                .file(Path::new(path))
                .filter(|_| read(path))?;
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

/// An ancestor may supply a config that changes discovery without changing the
/// checkout. Look only at directory entry names. An unreadable folder is uncertain.
fn plain_parents(root: &Path, scan: Scan) -> bool {
    root.ancestors().skip(1).all(|parent| {
        let Ok(mut entries) = std::fs::read_dir(parent) else {
            return false;
        };
        entries.all(|entry| {
            entry.is_ok_and(|entry| {
                entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| !scan.parent_config(name))
            })
        })
    })
}

/// The key's environment includes target variables as well as inherited ones. Runtime
/// options can change discovery and install loaders before any source is read.
fn standard(suite: &Suite, env: &[(OsString, OsString)]) -> bool {
    let runtime: &[&str] = match suite.tool {
        SuiteTool::Pytest { .. } => &["PYTHON", "PYTEST_"],
        _ => &[
            "NODE_", "BUN_", "TS_NODE_", "TSX_", "JEST_", "VITE_", "VITEST_", "BABEL_",
        ],
    };
    suite.launcher.is_empty()
        && suite.args.is_empty()
        && suite.paths.is_empty()
        && (suite.executable.is_none() || matches!(suite.tool, SuiteTool::Pytest { .. }))
        && env.iter().all(|(key, _)| {
            let key = key.to_ascii_uppercase();
            key.to_str()
                .is_some_and(|name| !runtime.iter().any(|prefix| name.starts_with(prefix)))
        })
}
