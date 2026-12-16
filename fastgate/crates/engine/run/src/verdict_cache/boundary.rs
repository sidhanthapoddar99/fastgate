//! One authority for a lane and its declared inputs. Observation may withdraw
//! that authority for a run. It cannot add a path to a project's promise.

use super::{Pending, Run, snapshot::Snapshot};
use crate::session::TargetReport;
use fastgate_base::env::{MEMORY_ENV, THREADS_ENV, TOOL_WIDTH_ENV_NAMES};
use fastgate_cache::{Unkeyable, declared::RunInputs};
use fastgate_diag::{
    Diagnostic,
    codes::config::{BOUNDARY_READ, UNWATCHED_FOLDER},
};
use fastgate_workspace::{config::Loaded, git::Repo};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Only the bytes that were actually loaded can be compared to the Git blob.
/// Local layers and flags may tune settings, never change lane ownership.
pub(super) fn committed(loaded: &Loaded, repo: &Repo, target: &str) -> Result<(), Unkeyable> {
    const LIMIT: usize = 16 << 20;
    for layer in &loaded.layers {
        let scopes = ["boundary", "include", "ignore"]
            .iter()
            .any(|key| layer.tree.at(&[key]).is_some());
        let assigns = ["boundary", "reads"]
            .iter()
            .any(|key| layer.tree.at(&["target", target, key]).is_some());
        if !scopes && !assigns && layer.file.as_ref() != Some(&loaded.file) {
            continue;
        }
        let why = || Unkeyable("boundary paths and reads must be committed in the project".into());
        let path = layer.file.as_ref().ok_or_else(why)?;
        let own = path.strip_prefix(&loaded.root).map_err(|_| why())?;
        let relative = fastgate_base::path::slashes(own).ok_or_else(why)?;
        let bytes = repo.committed_file(&relative, LIMIT).map_err(Unkeyable)?;
        if fastgate_base::fs::regular::read(path, LIMIT).ok().flatten() != Some(bytes) {
            return Err(Unkeyable(format!(
                "commit `{relative}` before relying on its boundaries"
            )));
        }
    }
    Ok(())
}

pub(super) fn grants(
    env: &BTreeMap<String, String>,
) -> impl Iterator<Item = (String, String)> + '_ {
    TOOL_WIDTH_ENV_NAMES
        .into_iter()
        .chain([THREADS_ENV, MEMORY_ENV])
        .filter_map(|k| Some((format!("grant {k}"), env.get(k)?.clone())))
}

pub(super) fn omitted(
    inputs: &RunInputs,
    mut paths: Vec<String>,
) -> Result<Vec<String>, Unkeyable> {
    if let Some(whole) = inputs.whole() {
        for path in whole.uncovered() {
            let name = fastgate_base::path::slashes(path)
                .ok_or_else(|| Unkeyable("a boundary path is not UTF-8".into()))?;
            paths.push(name);
        }
    }
    paths.sort_unstable();
    paths.dedup();
    Ok(paths)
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

impl Run<'_> {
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

    pub(super) fn contradiction(
        &mut self,
        target: &TargetReport,
        pending: &mut Pending,
    ) -> Option<String> {
        let watch = pending.watch.take()?;
        if let Ok(active) = &watch {
            self.warn_shallow(active.unwatched());
        }
        let result =
            watch.and_then(|watch| watch.finish_with(&compiled(&self.loaded.root, target)?));
        let why = result.err()?;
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
