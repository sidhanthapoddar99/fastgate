//! One bounded Cargo inventory per consulted workspace.

use super::known::{self, Question};
use super::{ChangedPath, graph::Graph};
use crate::metadata::{Query, graph::Metadata};
use fastgate_exec::process::owned;
use fastgate_run::verdict_cache::ask_limit;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

const MAX_BYTES: u64 = 8 * 1024 * 1024;

pub(super) struct Catalog<'a> {
    root: &'a Path,
    changes: Vec<ChangedPath<'a>>,
    graphs: Vec<Asked>,
    /// Manifests whose read completed without a usable graph, with the folder it started in: the
    /// same query on the same snapshot answers the same, so every caller shares the answer.
    unavailable: BTreeSet<(PathBuf, PathBuf)>,
    deadline: Option<Instant>,
    resolve: bool,
}

/// What Cargo said when it was asked from the folder `from`, whose settings it reads.
struct Asked {
    from: PathBuf,
    graph: Graph,
}

impl<'a> Catalog<'a> {
    pub(super) fn new(root: &'a Path, changes: Vec<ChangedPath<'a>>, resolve: bool) -> Self {
        Self {
            root,
            changes,
            graphs: Vec::new(),
            unavailable: BTreeSet::new(),
            deadline: None,
            resolve,
        }
    }

    /// Starts a new caller's turn: it gets its own deadline. Completed reads are kept, because they
    /// answer the same query on the same snapshot.
    pub(super) fn next_caller(&mut self) {
        self.deadline = None;
    }

    /// The changed Cargo inputs the graphs are read for.
    pub(super) fn changes(&self) -> &[ChangedPath<'a>] {
        &self.changes
    }

    /// The graph of the workspace that holds the manifest at `path`, as Cargo sees it from the
    /// folder `from`, or from the project's.
    pub(super) fn for_manifest(
        &mut self,
        path: &Path,
        from: Option<&Path>,
        default_packages: bool,
    ) -> (Option<&Graph>, PathBuf) {
        let path = self.root.join(path);
        let from = from.map_or_else(|| self.root.to_owned(), |from| self.root.join(from));
        let manifest = fastgate_base::path::canonical(&path).unwrap_or(path);
        let cached = self
            .graphs
            .iter()
            .position(|asked| asked.from == from && asked.graph.contains(&manifest));
        // Cargo supplies the root's default members only for a root-manifest query.
        if let Some(index) = cached
            && !(default_packages && self.graphs[index].graph.needs_root_defaults(&manifest))
        {
            return (Some(&self.graphs[index].graph), manifest);
        }
        let asked = (from, manifest);
        if self.unavailable.contains(&asked) || known::in_vain(&asked.1) {
            return (None, asked.1);
        }
        let (from, manifest) = asked;
        let graph = if self.resolve {
            match self.read(&manifest, &from, true) {
                Ok(None) => self.read(&manifest, &from, false),
                read => read,
            }
        } else {
            self.read(&manifest, &from, false)
        };
        let graph = match graph {
            Ok(graph) => graph,
            Err(Starved) => {
                known::note_in_vain(&manifest);
                return (None, manifest);
            }
        };
        let Some(graph) = graph.filter(|graph| graph.contains(&manifest)) else {
            self.unavailable.insert((from, manifest.clone()));
            return (None, manifest);
        };
        let index = cached.unwrap_or(self.graphs.len());
        let asked = Asked { from, graph };
        match cached {
            Some(index) => self.graphs[index] = asked,
            None => self.graphs.push(asked),
        }
        (Some(&self.graphs[index].graph), manifest)
    }

    /// The graph Cargo gave for `manifest`, `Ok(None)` when Cargo answered without a usable
    /// one, or `Starved` when there was no time or no way to ask.
    fn read(
        &mut self,
        manifest: &Path,
        from: &Path,
        resolve: bool,
    ) -> Result<Option<Graph>, Starved> {
        // A caller's metadata probes share one deadline. A stalled member cannot spend the
        // same budget again for every manifest in its workspace.
        let deadline = *self
            .deadline
            .get_or_insert_with(|| Instant::now() + ask_limit());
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
            .then(|| Question::new(from, &words, remaining))
            .flatten();
        if let Some(inventory) = question.as_ref().and_then(Question::known) {
            return Ok(Graph::new(inventory, manifest, &self.changes, self.resolve));
        }
        let mut command = Command::new("cargo");
        command
            .current_dir(from)
            .args(&words)
            .envs(fastgate_base::env::ASK_ONLY)
            .stderr(Stdio::null());
        // It ends with a stop of the run. One that was stopped, at the deadline too, gives no answer to
        // share.
        let answer = owned::answered_aside(&mut command, b"", MAX_BYTES, deadline);
        let answer = answer.map_err(|_| Starved)?;
        let inventory = answer.and_then(|answer| serde_json::from_slice::<Metadata>(&answer).ok());
        let Some(inventory) = inventory else {
            return Ok(None);
        };
        if resolve && inventory.resolve.is_none() {
            return Ok(None);
        }
        if let Some(question) = question {
            question.keep(&inventory);
        }
        Ok(Graph::new(inventory, manifest, &self.changes, self.resolve))
    }
}

/// No answer from Cargo within the caller's time.
struct Starved;

#[cfg(test)]
mod tests {
    use super::{Catalog, known};
    use std::path::{Path, PathBuf};
    use std::time::Instant;

    #[test]
    fn each_caller_gets_its_own_deadline_and_none_asks_again_for_what_got_no_answer() {
        let mut catalog = Catalog::new(Path::new("/"), Vec::new(), false);
        let manifest = PathBuf::from("/nowhere/Cargo.toml");
        let answered = PathBuf::from("/nowhere/answered/Cargo.toml");
        let answered = (PathBuf::from("/"), answered);
        // The first caller spent its whole budget, and Cargo answered another manifest with no
        // usable graph.
        catalog.deadline = Some(Instant::now());
        assert!(catalog.for_manifest(&manifest, None, false).0.is_none());
        assert!(known::in_vain(&manifest));
        catalog.unavailable.insert(answered.clone());
        catalog.next_caller();
        assert!(catalog.deadline.is_none());
        assert!(catalog.unavailable.contains(&answered));
        // It would have the time to ask now.
        assert!(catalog.for_manifest(&manifest, None, false).0.is_none());
        assert!(catalog.deadline.is_none());
    }
}
