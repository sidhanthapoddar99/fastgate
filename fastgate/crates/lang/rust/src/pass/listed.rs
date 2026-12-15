//! What a reads table needs to know of a Rust target before it may narrow the target's key. Cargo's
//! full graph names every path package the target builds, also those outside the workspace and
//! those a `[patch]` brings in. Each one whose build reads on its own must promise what it reads,
//! and a target that runs doctests narrows nothing.

use super::{canonical, doctests, local_packages, promises};
use crate::metadata::{
    Query,
    graph::{Metadata, Package},
};
use fastgate_run::language::{Ask, ToolQuery};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// What a reads table may rest on for one Rust target.
#[derive(Default)]
pub(super) struct Listed {
    /// The packages that need an entry of their own, with why.
    pub(super) promised: BTreeMap<String, &'static str>,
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

/// What the packages in `folders` of a Rust target need, from Cargo's full `graph` of the
/// workspace. A target that runs `doctests` narrows nothing.
pub(super) fn listed(
    graph: &Result<Metadata, String>,
    folders: &BTreeSet<PathBuf>,
    doctests: bool,
) -> Listed {
    let local = match graph
        .as_ref()
        .map_err(Clone::clone)
        .and_then(|it| placed(it, folders))
    {
        Ok(local) => local,
        Err(why) => return Listed::unlisted(why),
    };
    Listed {
        promised: promises(&local),
        unlisted: doctests.then(|| doctests::UNLISTED.to_owned()),
    }
}

/// Each package of `graph` in `folders`, with its folder, or an error when Cargo lists none at one
/// of them.
pub(super) fn placed<'g>(
    graph: &'g Metadata,
    folders: &BTreeSet<PathBuf>,
) -> Result<Vec<(&'g Package, PathBuf)>, String> {
    let local = local_packages(graph, folders);
    let placed = |folder: &&PathBuf| local.iter().any(|(_, at)| at == *folder);
    match folders.iter().find(|folder| !placed(folder)) {
        Some(folder) => Err(format!("Cargo lists no package at {}", folder.display())),
        None => Ok(local),
    }
}

/// Cargo's graph of the workspace at `manifest` with every dependency, path packages among them.
pub(super) fn graph(ask: &Ask<'_>, cwd: &Path, manifest: &Path) -> Result<Metadata, String> {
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
