//! The named services behind the current batch of snapshots. The next look replaces this batch.

use fastgate_resources::docker::{self, Image};

use super::Run;
use fastgate_base::fs::inspect::Identity;
use fastgate_cache::Unkeyable;
use fastgate_workspace::config::keys::resource::ResourceDef;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

#[derive(Serialize)]
enum ResourceFact<'a> {
    Container {
        image: &'a Image,
        spec: &'a ResourceDef,
        client: &'a (PathBuf, Identity),
        memory: u64,
        expansion: u8,
    },
}

type Observation = ((PathBuf, Identity), BTreeMap<String, Image>);

#[derive(Default)]
pub(super) struct Batch {
    pub(super) common: Option<(PathBuf, [u8; 32])>,
    facts: BTreeMap<String, Result<String, String>>,
    #[cfg(test)]
    pub(super) client: Option<PathBuf>,
}

impl Run<'_> {
    fn identity(
        &self,
        spec: &ResourceDef,
        image: &Image,
        client: &(PathBuf, Identity),
        memory: u64,
    ) -> Result<String, String> {
        let record = ResourceFact::Container {
            image,
            spec,
            client,
            memory,
            expansion: 1,
        };
        let data = serde_json::to_vec(&record).map_err(|_| "cannot encode container identity")?;
        Ok(fastgate_base::hex::encode(
            self.answers.keys().for_result(&Sha256::digest(data).into()),
        ))
    }

    /// An absent image made the original snapshot incomplete. Take a new
    /// pre-test snapshot after the pull. Never key a multiply owned part or
    /// bless intervening preparation with a later look.
    pub(crate) fn after_pull(&mut self, target: &str, env: BTreeMap<String, String>) {
        if self.pending.contains_key(target)
            || !self.looked.contains(target)
            || !self.decisions.contains_key(target)
            || !self.loaded.config.runs[target].needs.is_empty()
            || self
                .above
                .get(target)
                .is_some_and(|steps| !steps.is_empty())
        {
            return;
        }
        let decided = self.decide_all(&[(target.to_owned(), env)]);
        if decided.reused.contains_key(target) {
            self.forget(target);
        }
    }

    /// Verify a launch against the same private facts a pass would keep.
    pub(crate) fn verify_container_launch(
        &self,
        target: &str,
        client: &(PathBuf, Identity),
        images: &BTreeMap<String, Image>,
    ) -> Result<(), String> {
        let Some(pending) = self.pending.get(target) else {
            return Ok(());
        };
        let memory = self.loaded.container_memory();
        for name in &self.loaded.config.runs[target].resources {
            let spec = &self.loaded.project.resource[name].value;
            let image = images
                .get(&spec.image.value)
                .ok_or("missing image at launch")?;
            let digest = self.identity(spec, image, client, memory)?;
            if !pending
                .before
                .facts()
                .contains(&(format!("resource {name}"), digest))
            {
                return Err(format!("resource {name} changed after lookup"));
            }
        }
        Ok(())
    }

    pub(super) fn observe_resources<'a>(&mut self, targets: impl Iterator<Item = &'a str>) {
        if self.loaded.project.resource.is_empty() {
            return;
        }
        let names: BTreeSet<_> = targets
            .filter_map(|name| self.loaded.config.runs.get(name))
            .flat_map(|run| &run.resources)
            .collect();
        let specs = &self.loaded.project.resource;
        let requested: BTreeSet<_> = names
            .iter()
            .map(|name| specs[*name].value.image.value.as_str())
            .collect();
        self.resources.facts.clear();
        if requested.is_empty() {
            return;
        }
        let memory = self.loaded.container_memory();
        let observed = self.resources.observe(&requested);
        for name in names {
            let spec = &specs[name].value;
            let fact = observed
                .as_ref()
                .map_err(Clone::clone)
                .and_then(|(client, images)| {
                    let image = images
                        .get(&spec.image.value)
                        .ok_or("Docker could not resolve the image locally")?;
                    self.identity(spec, image, client, memory)
                });
            self.resources.facts.insert(name.clone(), fact);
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

    fn observe(&self, requested: &BTreeSet<&str>) -> Result<Observation, String> {
        let path = self.client()?;
        let stamp = || {
            std::fs::metadata(&path)
                .and_then(|m| Identity::from_path(&path, &m))
                .map_err(|_| "cannot verify Docker client")
        };
        let revision = stamp()?;
        let images = docker::inspect(&path, requested)?;
        if stamp()? != revision {
            return Err("Docker client changed during inspection".into());
        }
        Ok(((path, revision), images))
    }

    fn client(&self) -> Result<PathBuf, String> {
        #[cfg(test)]
        if let Some(client) = &self.client {
            return Ok(client.clone());
        }
        docker::client()
    }

    pub(super) fn append(
        &self,
        bindings: &[String],
        root: &std::path::Path,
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
            files.push(
                root.join(".fastgate/resources")
                    .join(format!("{name}.toml")),
            );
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
