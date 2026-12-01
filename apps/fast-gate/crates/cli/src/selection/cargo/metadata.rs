//! One bounded Cargo inventory per consulted workspace.

use super::{ChangedPath, graph::Graph};
use fast_gate_process::process::capture::Session;
use serde::Deserialize;
use std::cell::OnceCell;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(5);
const MAX_BYTES: usize = 8 * 1024 * 1024;

pub(super) struct Catalog<'a> {
    root: &'a Path,
    changes: &'a [ChangedPath<'a>],
    graphs: Vec<Graph>,
    unavailable: BTreeSet<PathBuf>,
    session: OnceCell<Option<Session>>,
    deadline: Option<Instant>,
}

impl<'a> Catalog<'a> {
    pub(super) fn new(root: &'a Path, changes: &'a [ChangedPath<'a>]) -> Self {
        Self {
            root,
            changes,
            graphs: Vec::new(),
            unavailable: BTreeSet::new(),
            session: OnceCell::new(),
            deadline: None,
        }
    }

    pub(super) fn for_manifest(
        &mut self,
        path: &Path,
        default_packages: bool,
    ) -> (Option<&Graph>, PathBuf) {
        let path = self.root.join(path);
        let manifest = path.canonicalize().unwrap_or(path);
        let cached = self
            .graphs
            .iter()
            .position(|graph| graph.contains(&manifest));
        // Cargo supplies the root's default members only for a root-manifest query.
        if let Some(index) = cached
            && !(default_packages && self.graphs[index].needs_root_defaults(&manifest))
        {
            return (Some(&self.graphs[index]), manifest);
        }
        if self.unavailable.contains(&manifest) {
            return (None, manifest);
        }
        if let Some(graph) = self
            .read(&manifest)
            .filter(|graph| graph.contains(&manifest))
        {
            if let Some(index) = cached {
                self.graphs[index] = graph;
                return (Some(&self.graphs[index]), manifest);
            }
            self.graphs.push(graph);
            return (self.graphs.last(), manifest);
        }
        self.unavailable.insert(manifest.clone());
        (None, manifest)
    }

    fn read(&mut self, manifest: &Path) -> Option<Graph> {
        // All metadata probes share one deadline. A stalled member cannot spend the
        // same budget again for every manifest in its workspace.
        let deadline = *self
            .deadline
            .get_or_insert_with(|| Instant::now() + TIMEOUT);
        if Instant::now() >= deadline {
            return None;
        }
        let session = self.session.get_or_init(|| Session::new().ok()).as_ref()?;
        let mut command = Command::new("cargo");
        command
            .current_dir(self.root)
            .args([
                "metadata",
                "--format-version=1",
                "--no-deps",
                "--offline",
                "--locked",
                "--manifest-path",
            ])
            .arg(manifest);
        let remaining = deadline.checked_duration_since(Instant::now())?;
        let output = session
            .run(&command, false, Vec::new(), remaining, MAX_BYTES)
            .ok()?;
        if output.code != Some(0) {
            return None;
        }
        let inventory = serde_json::from_str(&output.stdout).ok()?;
        Graph::new(inventory, manifest, self.changes)
    }
}

#[derive(Deserialize)]
pub(super) struct Inventory {
    pub workspace_root: PathBuf,
    pub workspace_members: BTreeSet<String>,
    pub workspace_default_members: BTreeSet<String>,
    pub packages: Vec<Package>,
}

#[derive(Deserialize)]
pub(super) struct Package {
    pub id: String,
    pub name: String,
    pub version: String,
    pub manifest_path: PathBuf,
    pub dependencies: Vec<Dependency>,
    pub targets: Vec<Target>,
}

#[derive(Deserialize)]
pub(super) struct Dependency {
    pub name: String,
    pub path: Option<PathBuf>,
}

#[derive(Deserialize)]
pub(super) struct Target {
    pub src_path: PathBuf,
}
