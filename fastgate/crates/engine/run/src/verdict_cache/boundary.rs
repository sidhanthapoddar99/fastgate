//! Committed boundaries, and the watch on ignored files the key of a boundary's target leaves out.
//! What the watch sees can add an ignored file to a pass or keep this run's pass from being
//! stored. It never narrows the declared inputs, changes which targets an edit selects, or deletes
//! an earlier pass. A file Git lists is never watched: the kernel names no reader, and any program
//! on the machine may read a listed file during a run.

mod learned;
mod notice;
mod observed;
mod watch;

pub(super) use learned::Recorded;
pub(super) use watch::Watch;

use super::{Pending, Run};
use crate::session::TargetReport;
use crate::verdict::TargetStatus;
use fastgate_cache::Unkeyable;
use fastgate_diag::Diagnostic;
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
            let scopes = ["boundaries", "boundary", "include", "ignore"]
                .iter()
                .any(|key| layer.tree.at(&[key]).is_some());
            let assigns = ["boundary", "reads", "rewrites"]
                .iter()
                .any(|key| layer.tree.at(&["target", target, key]).is_some());
            let excludes = layer.tree.at(&["cache", "exclude"]).is_some();
            if !scopes && !assigns && !excludes && layer.file.as_ref() != Some(&loaded.file) {
                continue;
            }
            let why = || {
                Unkeyable(
                    "boundary paths, reads and rewrites must be committed in the project".into(),
                )
            };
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
/// stamp checked before publication and on lookup. Its open is claimed.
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
    (loaded.project.warnings.runtime_watch && !fastgate_reuse::observe::AVAILABLE).then(|| {
        Diagnostic::warning(&fastgate_diag::codes::config::NO_RUNTIME_WATCH,
            "This host relies on committed boundaries and reads. Only Linux watches omitted inputs. Review paths, include and reads before relying on saved passes.")
    })
}

impl Run<'_> {
    /// Plans the watch of a target that runs fresh: the ignored entries its key leaves out, in
    /// its reach.
    pub(super) fn plan_watch(&self, target: &str, pending: &mut Pending) {
        let before = &pending.before;
        let Some(whole) = before.inputs.whole() else {
            return;
        };
        let prefix = &self.place.repo.prefix;
        let reach = watch::Reach::of(&self.loaded.project, prefix, target);
        let root = before.files.root();
        pending.watch = Watch::plan(root, whole.uncovered(), &before.outputs, &reach);
    }

    /// The target starts: its planned watch begins.
    pub(crate) fn target_starts(&mut self, target: &str) {
        if let Some(pending) = self.pending.get_mut(target)
            && matches!(pending.watch, Watch::Planned(_))
        {
            let _watch = fastgate_base::trace::target_span("cache_input_watch", target);
            pending.watch.advance(watch::Moment::Start);
        }
    }

    /// The target ended: its watch stops, so what later targets of the run do is not its own.
    pub(crate) fn target_ends(&mut self, target: &str) {
        if let Some(pending) = self.pending.get_mut(target) {
            pending.watch.advance(watch::Moment::End);
        }
    }

    pub(super) fn warn_platform_once(&mut self) {
        if let Some(warning) = platform_warning(self.loaded)
            && self.store.first_watch_notice(&self.loaded.root)
        {
            self.wrong.push(warning);
        }
    }

    /// What the watch on `target` adds to its pass, and why the run stores none, if so. Only a
    /// passing target can store a pass, so only its watch costs a stamp or a warning.
    pub(super) fn conclude_watch(
        &mut self,
        target: &TargetReport,
        pending: &mut Pending,
    ) -> Option<String> {
        let observed = std::mem::take(&mut pending.watch).observed()?;
        if target.status != TargetStatus::Passed {
            return None;
        }
        self.warn_gaps(&observed.gaps);
        if observed.stable.is_empty() && observed.changed.is_empty() {
            return None;
        }
        let whole = pending.before.inputs.whole()?;
        let compiled = match compiled(&self.loaded.root, target) {
            Ok(compiled) => compiled,
            Err(why) => return Some(format!("{why}, so no pass is stored")),
        };
        let stamps = pending.before.inputs.stamps();
        let stamped: BTreeSet<PathBuf> = stamps
            .iter()
            .map(|stamp| stamp.path_from(&self.loaded.root))
            .collect();
        let root = pending.before.files.root();
        let claims = |path: &Path| {
            compiled.contains(path)
                || stamped.contains(path)
                || whole.answers_for(path)
                || pending.learned.holds(root, path)
        };
        let view = observed::View {
            root,
            uncovered: whole.uncovered(),
            claims: &claims,
        };
        let done = observed::conclude(observed, &view, observed::BOUND);
        if let Some((path, name)) = &done.changed {
            self.warn_changed(&target.name, path, name);
        }
        if let Some(stamped) = &done.stamped {
            self.warn_stamped(&target.name, stamped);
        }
        pending.observed.extend(done.stamps);
        pending.learned.learn(done.learned);
        done.withhold
    }
}
