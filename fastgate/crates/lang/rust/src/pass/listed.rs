//! What a reads table needs to know of a Rust target before it may narrow the target's key. Cargo's
//! full graph names every path package the target builds, also those outside the workspace and
//! those a `[patch]` brings in. Each one whose build reads on its own must promise what it reads,
//! and what the doctests read must all be listed.

use super::{canonical, doctests, local_packages, promises};
use crate::metadata::{Query, graph::Metadata};
use fastgate_run::language::{Ask, ToolQuery};
use fastgate_workspace::config::RustTest;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// What a reads table may rest on for one Rust target.
#[derive(Default)]
pub(super) struct Listed {
    /// The packages that need an entry of their own, with why.
    pub(super) promised: BTreeMap<String, &'static str>,
    /// Files outside the packages that their doctests read.
    pub(super) files: BTreeSet<PathBuf>,
    /// Why the target's reads cannot all be listed, so the table narrows nothing.
    pub(super) unlisted: Option<String>,
}

impl Listed {
    fn unlisted(why: String) -> Self {
        Self {
            unlisted: Some(why),
            ..Self::default()
        }
    }
}

/// What the packages in `folders` of the Rust target `test` need, from Cargo's full graph of the
/// workspace at `manifest`, asked in `cwd`.
pub(super) fn listed(
    ask: &Ask<'_>,
    (cwd, manifest): (&Path, &Path),
    test: &RustTest,
    folders: &BTreeSet<PathBuf>,
) -> Listed {
    let graph = match graph(ask, cwd, manifest) {
        Ok(graph) => graph,
        Err(why) => return Listed::unlisted(why),
    };
    let local = local_packages(&graph, folders);
    let placed = |folder: &&PathBuf| local.iter().any(|(_, at)| at == *folder);
    if let Some(folder) = folders.iter().find(|folder| !placed(folder)) {
        let why = format!("Cargo lists no package at {}", folder.display());
        return Listed::unlisted(why);
    }
    let mut listed = Listed {
        promised: promises(&local),
        ..Listed::default()
    };
    if test.runs_doctests() {
        match doctests::scan(&local) {
            Ok(files) => listed.files = files,
            Err(why) => listed.unlisted = Some(why),
        }
    }
    listed
}

/// Cargo's graph of the workspace at `manifest` with every dependency, path packages among them.
fn graph(ask: &Ask<'_>, cwd: &Path, manifest: &Path) -> Result<Metadata, String> {
    let query = Query {
        offline: true,
        resolve: true,
    };
    let query = ToolQuery {
        program: "cargo".into(),
        args: query.args(&manifest.to_string_lossy()),
        cwd: cwd.to_owned(),
    };
    let text = ask(&query).map_err(|why| format!("Cargo did not list every package ({why})"))?;
    let graph: Metadata = serde_json::from_str(&text)
        .map_err(|_| "Cargo's list of every package could not be read".to_owned())?;
    // A package whose manifest cannot be placed is one that nothing here can list.
    for package in &graph.packages {
        if package.source.is_none() {
            canonical(&package.manifest_path)?;
        }
    }
    Ok(graph)
}
