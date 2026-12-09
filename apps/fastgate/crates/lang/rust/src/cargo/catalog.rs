//! One bounded Cargo inventory per consulted workspace.

use super::{ChangedPath, graph::Graph};
use crate::metadata::{Query, graph::Metadata};
use fastgate_exec::process::capture::Session;
use std::cell::OnceCell;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(5);
const MAX_BYTES: usize = 8 * 1024 * 1024;

pub(super) struct Catalog<'a> {
    root: &'a Path,
    changes: Vec<ChangedPath<'a>>,
    graphs: Vec<Graph>,
    unavailable: BTreeSet<PathBuf>,
    session: OnceCell<Option<Session>>,
    deadline: Option<Instant>,
    resolve: bool,
}

impl<'a> Catalog<'a> {
    pub(super) fn new(root: &'a Path, changes: Vec<ChangedPath<'a>>, resolve: bool) -> Self {
        Self {
            root,
            changes,
            graphs: Vec::new(),
            unavailable: BTreeSet::new(),
            session: OnceCell::new(),
            deadline: None,
            resolve,
        }
    }

    /// The changed Cargo inputs the graphs are read for.
    pub(super) fn changes(&self) -> &[ChangedPath<'a>] {
        &self.changes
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
        let graph = if self.resolve {
            self.read(&manifest, true)
                .or_else(|| self.read(&manifest, false))
        } else {
            self.read(&manifest, false)
        };
        if let Some(graph) = graph.filter(|graph| graph.contains(&manifest)) {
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

    fn read(&mut self, manifest: &Path, resolve: bool) -> Option<Graph> {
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
        let query = Query {
            offline: true,
            resolve,
        };
        command
            .current_dir(self.root)
            .args(query.words())
            .arg(manifest);
        let remaining = deadline.checked_duration_since(Instant::now())?;
        let output = session
            .run(&command, false, Vec::new(), remaining, MAX_BYTES)
            .ok()?;
        if output.code != Some(0) {
            return None;
        }
        let inventory: Metadata = serde_json::from_str(&output.stdout).ok()?;
        if resolve && inventory.resolve.is_none() {
            return None;
        }
        Graph::new(inventory, manifest, &self.changes)
    }
}
