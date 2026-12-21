//! A command resource needs fresh evidence before any consumer can reuse a pass.
use super::Run;
use fastgate_cache::Unkeyable;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

#[derive(Default)]
pub(super) struct Batch {
    pub(super) common: Option<(PathBuf, [u8; 32])>,
    facts: BTreeMap<String, Result<String, String>>,
}

impl Run<'_> {
    pub(super) fn observe_resources<'a>(&mut self, targets: impl Iterator<Item = &'a str>) {
        if self.loaded.project.resource.is_empty() {
            return;
        }
        self.resources.facts.clear();
        for name in targets
            .filter_map(|name| self.loaded.config.runs.get(name))
            .flat_map(|run| &run.resources)
        {
            self.resources
                .facts
                .entry(name.clone())
                .or_insert_with(|| Err("command inputs have not been verified".into()));
        }
    }
}

impl Batch {
    pub(super) fn new(loaded: &fastgate_workspace::config::Loaded) -> Self {
        use fastgate_workspace::config::LayerKind;
        let mut batch = Self::default();
        if loaded.project.resource.is_empty() {
            return batch;
        }
        let global = loaded
            .layers
            .iter()
            .find(|layer| layer.kind == LayerKind::Global);
        if let Some(layer) = global
            && let Some(file) = &layer.file
            && !file.starts_with(&loaded.root)
            && layer.tree.at(&["resources"]).is_some()
        {
            let mut settings = layer.tree.clone();
            settings.take(&["resources"]);
            let mut hash = Sha256::new_with_prefix(b"machine settings v1\0");
            hash.update(settings.to_json().to_string());
            batch.common = Some((file.clone(), hash.finalize().into()));
        }
        batch
    }

    pub(super) fn append(
        &self,
        bindings: &[String],
        loaded: &fastgate_workspace::config::Loaded,
        files: &mut Vec<PathBuf>,
        facts: &mut Vec<(String, String)>,
    ) -> Result<(), Unkeyable> {
        if bindings.is_empty() {
            return Ok(());
        }
        let mut ordered = bindings.iter().collect::<Vec<_>>();
        ordered.sort_unstable();
        for name in ordered {
            let value = match self.facts.get(name) {
                Some(Ok(digest)) => digest,
                Some(Err(why)) => return Err(Unkeyable(format!("resource `{name}`: {why}"))),
                None => return Err(Unkeyable(format!("resource `{name}` was not inspected"))),
            };
            files.push(loaded.root.join(loaded.resource_path(name)));
            facts.push((format!("resource {name}"), value.clone()));
        }
        Ok(())
    }
}

impl<'a> Run<'a> {
    /// A changed-only plan may omit a leaf only if this checkout's last key still
    /// matches a confirmed full pass. A plan never publishes a decision or hints.
    pub fn confirmed_resources(
        scope: super::Scope<'a>,
        asked: Vec<super::Asked>,
    ) -> BTreeSet<String> {
        let loaded = scope.loaded;
        let reload = Box::new(move || Some(loaded.options.clone()));
        let Some(run) = Self::open(scope, reload, true) else {
            return BTreeSet::new();
        };
        run.confirm_consumers(asked)
    }

    pub(super) fn confirm_consumers(mut self, mut asked: Vec<super::Asked>) -> BTreeSet<String> {
        self.checks = super::check::Checks::Drawn;
        let mut previous = BTreeMap::new();
        asked.retain(|(name, _, _)| {
            if !self.permits(name) || self.scoped.contains_key(name) {
                return false;
            }
            let Some(parts) = self.store.previous_parts(&self.loaded.root, name) else {
                return false;
            };
            if !parts.keys().any(|key| key.starts_with("resource ")) {
                return false;
            }
            previous.insert(name.clone(), parts);
            true
        });
        if asked.is_empty() {
            return BTreeSet::new();
        }
        let decided = self.decide_leaves(asked, &BTreeSet::new());
        decided
            .reused
            .into_keys()
            .filter(|name| {
                self.decisions
                    .get(name)
                    .and_then(|(key, _)| key.as_ref())
                    .is_some_and(|key| previous.get(name) == Some(&key.parts))
            })
            .collect()
    }
}
