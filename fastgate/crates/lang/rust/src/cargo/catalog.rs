//! One bounded Cargo inventory per consulted workspace.

use super::{ChangedPath, graph::Graph, known::Question};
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
    /// Manifests whose read completed without a usable graph: the same query on the same
    /// snapshot answers the same, so every caller shares the answer.
    unavailable: BTreeSet<PathBuf>,
    /// Manifests the current caller ran out of time for, or could not ask Cargo about. The next
    /// caller tries them again within its own deadline.
    starved: BTreeSet<PathBuf>,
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
            starved: BTreeSet::new(),
            session: OnceCell::new(),
            deadline: None,
            resolve,
        }
    }

    /// Starts a new caller's turn: it gets its own deadline and tries again every manifest an
    /// earlier caller ran out of time for, as it would with a catalog of its own. Completed
    /// reads are kept, because they answer the same query on the same snapshot.
    pub(super) fn next_caller(&mut self) {
        self.deadline = None;
        self.starved.clear();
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
        let manifest = fastgate_base::path::canonical(&path).unwrap_or(path);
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
        if self.unavailable.contains(&manifest) || self.starved.contains(&manifest) {
            return (None, manifest);
        }
        let graph = if self.resolve {
            match self.read(&manifest, true) {
                Ok(None) => self.read(&manifest, false),
                read => read,
            }
        } else {
            self.read(&manifest, false)
        };
        let graph = match graph {
            Ok(graph) => graph,
            Err(Starved) => {
                self.starved.insert(manifest.clone());
                return (None, manifest);
            }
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

    /// The graph Cargo gave for `manifest`, `Ok(None)` when Cargo answered without a usable
    /// one, or `Starved` when there was no time or no way to ask.
    fn read(&mut self, manifest: &Path, resolve: bool) -> Result<Option<Graph>, Starved> {
        // A caller's metadata probes share one deadline. A stalled member cannot spend the
        // same budget again for every manifest in its workspace.
        let deadline = *self
            .deadline
            .get_or_insert_with(|| Instant::now() + TIMEOUT);
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
            .ok_or(Starved)?;
        let query = Query {
            offline: true,
            resolve,
        };
        let Some(name) = manifest.to_str() else {
            return Ok(None);
        };
        let words = query.args(name);
        // Only the full answer takes longer than its proof.
        let question = resolve
            .then(|| Question::new(self.root, &words, remaining))
            .flatten();
        if let Some(inventory) = question.as_ref().and_then(Question::known) {
            return Ok(Graph::new(inventory, manifest, &self.changes));
        }
        let session = self
            .session
            .get_or_init(|| Session::new().ok())
            .as_ref()
            .ok_or(Starved)?;
        let mut command = Command::new("cargo");
        command
            .current_dir(self.root)
            .args(&words)
            .envs(fastgate_base::env::ASK_ONLY);
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or(Starved)?;
        // A run that fails, including one stopped at the deadline, gives no answer to share.
        let output = session
            .run(&command, remaining, MAX_BYTES)
            .map_err(|_| Starved)?;
        if output.code != Some(0) {
            return Ok(None);
        }
        let Ok(inventory) = serde_json::from_str::<Metadata>(&output.stdout) else {
            return Ok(None);
        };
        if resolve && inventory.resolve.is_none() {
            return Ok(None);
        }
        if let Some(question) = question {
            question.keep(&inventory);
        }
        Ok(Graph::new(inventory, manifest, &self.changes))
    }
}

/// No answer from Cargo within the caller's time.
struct Starved;

#[cfg(test)]
mod tests {
    use super::Catalog;
    use std::path::{Path, PathBuf};
    use std::time::Instant;

    #[test]
    fn each_caller_gets_its_own_deadline_and_retries_what_the_last_could_not_read() {
        let mut catalog = Catalog::new(Path::new("/"), Vec::new(), false);
        let manifest = PathBuf::from("/nowhere/Cargo.toml");
        let answered = PathBuf::from("/nowhere/answered/Cargo.toml");
        // The first caller spent its whole budget, and Cargo answered another manifest with no
        // usable graph.
        catalog.deadline = Some(Instant::now());
        assert!(catalog.for_manifest(&manifest, false).0.is_none());
        assert!(catalog.starved.contains(&manifest));
        catalog.unavailable.insert(answered.clone());
        catalog.next_caller();
        assert!(catalog.deadline.is_none());
        assert!(!catalog.starved.contains(&manifest));
        assert!(catalog.unavailable.contains(&answered));
    }
}
