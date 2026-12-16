//! Observations can add ignored files to a pass or veto it. They never narrow
//! the declared inputs or change which targets an edit selects.

mod observed;
mod starting;
pub(super) use starting::StartingOutputs;

use super::{Pending, Run, snapshot::Snapshot};
use crate::session::TargetReport;
use fastgate_cache::Unkeyable;
use fastgate_diag::{
    Diagnostic,
    codes::config::{BOUNDARY_READ, UNWATCHED_FOLDER},
};
use fastgate_workspace::{config::Loaded, git::Repo};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// A loaded layer can supply several targets. Verify the exact bytes
/// parsed by the loader once, sharing the answer across snapshot workers.
#[derive(Default)]
pub(super) struct Contracts(OnceLock<Result<BTreeSet<String>, Unkeyable>>);

impl Contracts {
    fn verified(loaded: &Loaded, repo: &Repo) -> Result<BTreeSet<String>, Unkeyable> {
        let names = loaded
            .layers
            .iter()
            .filter_map(|layer| {
                let path = layer.file.as_ref()?.strip_prefix(&loaded.root).ok()?;
                fastgate_base::path::slashes(path)
            })
            .collect::<Vec<_>>();
        let ids = repo.committed_blobs(&names).map_err(Unkeyable)?;
        let mut verified = BTreeSet::new();
        let mut filtered = BTreeMap::new();
        for (name, id) in ids {
            let Some(bytes) = loaded.loaded_bytes(&loaded.root.join(&name)) else {
                continue;
            };
            if fastgate_cache::input::matches_blob(bytes, &id) {
                verified.insert(name);
            } else {
                filtered.insert(name, (id, bytes));
            }
        }
        verified.extend(repo.converted_declarations(&filtered).map_err(Unkeyable)?);
        Ok(verified)
    }

    pub(super) fn check(
        &self,
        loaded: &Loaded,
        repo: &Repo,
        target: &str,
    ) -> Result<(), Unkeyable> {
        for layer in &loaded.layers {
            let scopes = ["boundary", "include", "ignore"]
                .iter()
                .any(|key| layer.tree.at(&[key]).is_some());
            let assigns = ["boundary", "reads"]
                .iter()
                .any(|key| layer.tree.at(&["target", target, key]).is_some());
            let excludes = layer.tree.at(&["cache", "exclude"]).is_some();
            if !scopes && !assigns && !excludes && layer.file.as_ref() != Some(&loaded.file) {
                continue;
            }
            let why =
                || Unkeyable("boundary paths and reads must be committed in the project".into());
            let path = layer.file.as_ref().ok_or_else(why)?;
            let own = path.strip_prefix(&loaded.root).map_err(|_| why())?;
            let relative = fastgate_base::path::slashes(own).ok_or_else(why)?;
            let verified = self.0.get_or_init(|| Self::verified(loaded, repo));
            if !verified.as_ref().map_err(Clone::clone)?.contains(&relative) {
                return Err(Unkeyable(format!(
                    "commit `{relative}` before relying on its boundaries"
                )));
            }
        }
        Ok(())
    }
}

/// A compiler-proved file already contributes its bytes through the independent
/// stamp checked before publication and on lookup. Its open is accounted for.
fn compiled(root: &Path, target: &TargetReport) -> Result<BTreeSet<PathBuf>, String> {
    let mut covered = BTreeSet::new();
    if let Some(inputs) = &target.compiled_inputs {
        for path in inputs.files.keys() {
            let found = fastgate_cache::input::resolve_compiled_links(root, path)?;
            covered.insert(found.path);
        }
    }
    Ok(covered)
}

/// The project owns the declaration even on a host with no open observer.
pub fn platform_warning(loaded: &Loaded) -> Option<Diagnostic> {
    (loaded.project.warnings.runtime_watch && !fastgate_reuse::watch::AVAILABLE).then(|| {
        Diagnostic::warning(&fastgate_diag::codes::config::NO_RUNTIME_WATCH,
            "This host relies on committed boundaries and reads. Only Linux watches omitted inputs. Review paths, include and reads before relying on saved passes.")
    })
}

pub(super) type Lanes = BTreeMap<String, fastgate_workspace::boundary::Scope>;

impl Run<'_> {
    /// Kernel watches have no process attribution. Separate other targets,
    /// whose combined lanes are allowed, from parts of the same target,
    /// whose ambiguous reads must count toward each candidate pass.
    pub fn parallel_lanes(&mut self, selection: &[String], own: &str, part: Option<&str>) {
        // Siblings share one selection. Keep watching their inputs and count an
        // ambiguous open in every part that saw it, including the actual reader.
        if let Some(part) = part
            && let Some(leaves) = self.loaded.config.graph.leaves(own)
        {
            for name in leaves
                .iter()
                .map(|leaf| leaf.id.run_name())
                .filter(|name| *name != part)
            {
                if let Ok(scope) =
                    fastgate_workspace::boundary::Scope::new(&self.loaded.project, name)
                {
                    self.siblings.insert(name.to_owned(), scope);
                }
            }
        }
        for name in selection.iter().filter(|name| name.as_str() != own) {
            if let Ok(scope) = fastgate_workspace::boundary::Scope::new(&self.loaded.project, name)
            {
                self.peers.insert(name.clone(), scope);
            }
        }
    }

    pub(crate) fn single_watch(&self, target: &str) -> Option<&fastgate_reuse::watch::Watch> {
        if !fastgate_reuse::watch::AVAILABLE || !self.peers.is_empty() {
            return None;
        }
        self.pending.get(target)?.watch.as_ref()?.as_ref().ok()
    }

    fn in_lanes(&self, lanes: &Lanes, name: &str) -> bool {
        if lanes.is_empty() {
            return false;
        }
        let Some(relative) = name.strip_prefix(&self.place.repo.prefix) else {
            return false;
        };
        lanes.values().any(|scope| scope.matches(relative))
            || self
                .loaded
                .compiled
                .read_hits(relative)
                .any(|(name, _)| lanes.contains_key(name))
    }

    pub(super) fn watch_omissions(&self, target: &str, pending: &mut Pending) {
        let mut names = pending.before.omitted.clone();
        if !self.peers.is_empty() {
            names.retain(|path| {
                !self.in_lanes(&self.peers, path) || self.in_lanes(&self.siblings, path)
            });
        }
        if !names.is_empty() && fastgate_reuse::watch::AVAILABLE {
            let _watch = fastgate_base::trace::target_span("cache_input_watch", target);
            let root = pending.before.files.root();
            let ignored = pending
                .before
                .inputs
                .whole()
                .map_or(&[][..], |whole| whole.uncovered());
            if !ignored.is_empty() {
                pending
                    .outputs
                    .prior(root, ignored, self.store.rewrites(target));
            }
            pending.watch = Some(fastgate_reuse::watch::Watch::observe(
                root,
                &names,
                ignored,
                &mut |path, size| pending.outputs.sample(root, path, size),
            ));
        }
    }

    pub(super) fn warn_platform_once(&mut self) {
        if let Some(warning) = platform_warning(self.loaded)
            && self.store.first_watch_notice(&self.loaded.root)
        {
            self.wrong.push(warning);
        }
    }

    fn warn_shallow(&mut self, paths: &[String]) {
        if paths.is_empty()
            || !self.loaded.project.warnings.unwatched_folder
            || self.wrong.iter().any(|d| d.code.id == UNWATCHED_FOLDER.id)
        {
            return;
        }
        let path = &paths[0];
        let text = format!(
            "Only direct opens in ignored folder `{path}` are watched. Deep reads cannot invalidate a pass. Add test inputs to `include`."
        );
        self.wrong.push(Diagnostic::warning(
            &UNWATCHED_FOLDER,
            crate::session::run_redactor(&self.loaded.config, None).apply(&text),
        ));
    }

    // A hit launches no test. Revisit only the ignored folders for the
    // warning, without installing watches on the rest of the checkout.
    pub(super) fn warn_hit(&mut self, before: &Snapshot) {
        if !self.loaded.project.warnings.unwatched_folder {
            return;
        }
        let Some(whole) = before.inputs.whole() else {
            return;
        };
        let root = before.files.root();
        for path in whole.uncovered() {
            let Some(name) = fastgate_base::path::slashes(path) else {
                continue;
            };
            if fastgate_reuse::watch::shallow(&root.join(path)) {
                self.warn_shallow(&[name]);
                break;
            }
        }
    }

    fn accounted(
        &self,
        target: &TargetReport,
        pending: &Pending,
    ) -> Result<BTreeSet<PathBuf>, String> {
        let mut covered = compiled(&self.loaded.root, target)?;
        if !self.peers.is_empty()
            && let Some(inputs) = &target.compiled_inputs
        {
            covered.extend(
                inputs
                    .peer_files
                    .iter()
                    .filter_map(|path| fastgate_base::path::canonical(path).ok()),
            );
        }
        covered.extend(
            pending
                .before
                .inputs
                .stamps()
                .iter()
                .map(|stamp| stamp.path_from(&self.loaded.root)),
        );
        Ok(covered)
    }

    pub(super) fn contradiction(
        &mut self,
        target: &TargetReport,
        pending: &mut Pending,
    ) -> Option<String> {
        let watch = pending.watch.take()?;
        if let Ok(active) = &watch {
            self.warn_shallow(active.unwatched());
        }
        let result = watch.and_then(|watch| {
            let ended = super::unix_now();
            let mut opened = watch.reads()?;
            if opened.paths.is_empty() {
                return Ok(());
            }
            let covered = self.accounted(target, pending)?;
            opened.paths.retain(|path| !covered.contains(path));
            self.stamp_observed(target, pending, opened, ended)
        });
        pending.outputs.files.clear();
        let why = result.err()?;
        if !pending.outputs.rewritten.is_empty() {
            let mut hints = pending.outputs.known.take().unwrap_or_default();
            let previous = hints.len();
            hints.append(&mut pending.outputs.rewritten);
            if hints.len() != previous {
                self.store.keep_rewrites(&target.name, &hints);
            }
        }
        let dropped = self.store.forget_verdicts(&target.name);
        let why = match dropped {
            Ok(()) => format!("{why}. No pass kept for `{}`", target.name),
            Err(error) => format!("{why}. Failed to discard earlier passes: {}", error.0),
        };
        if self.loaded.project.warnings.ignored_read {
            let text = format!(
                "{why}. If this is an input, add it to the boundary's `paths` or the target's `reads`. Use `include` for an ignored file."
            );
            self.wrong.push(Diagnostic::warning(
                &BOUNDARY_READ,
                crate::session::run_redactor(&self.loaded.config, None).apply(&text),
            ));
        }
        Some(why)
    }
}
