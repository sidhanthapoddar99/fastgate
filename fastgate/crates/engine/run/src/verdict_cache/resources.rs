//! The named services behind the current batch of snapshots. The next look replaces this batch.

mod docker;

use super::Run;
use fastgate_base::fs::inspect::Identity;
use fastgate_cache::Unkeyable;
use fastgate_workspace::config::keys::resource::ResourceDef;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

#[derive(Default, Serialize, PartialEq, Clone)]
struct Image {
    engine: String,
    endpoint: String,
    platform: String,
    id: String,
}

#[derive(Serialize)]
enum ResourceFact<'a> {
    Container {
        image: &'a Image,
        spec: &'a ResourceDef,
        client: &'a (PathBuf, Identity),
        expansion: u8,
    },
}

type Observation = ((PathBuf, Identity), BTreeMap<String, Image>);

#[derive(Default)]
pub(super) struct Batch {
    facts: BTreeMap<String, Result<String, String>>,
    #[cfg(test)]
    pub(super) client: Option<PathBuf>,
}

impl Run<'_> {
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
                    let record = ResourceFact::Container {
                        image,
                        spec,
                        client,
                        expansion: 1,
                    };
                    let data = serde_json::to_vec(&record)
                        .map_err(|_| "cannot encode container identity")?;
                    let digest = self.answers.keys().for_result(&Sha256::digest(data).into());
                    Ok(fastgate_base::hex::encode(digest))
                });
            self.resources.facts.insert(name.clone(), fact);
        }
    }
}

impl Batch {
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
        let cwd = std::env::current_dir().map_err(|_| "unknown Docker client directory")?;
        let search = std::env::var_os("PATH").unwrap_or_default();
        fastgate_base::executable::which(&cwd, &search, "docker")
            .ok_or_else(|| "Docker client unavailable".to_owned())
    }

    pub(super) fn append(
        &self,
        bindings: &[String],
        facts: &mut Vec<(String, String)>,
    ) -> Result<(), Unkeyable> {
        let mut ordered = bindings.iter().collect::<Vec<_>>();
        ordered.sort_unstable();
        for name in ordered {
            let value = match self.facts.get(name) {
                Some(Ok(digest)) => digest,
                Some(Err(why)) => return Err(Unkeyable(format!("resource `{name}`: {why}"))),
                None => return Err(Unkeyable(format!("resource `{name}` was not inspected"))),
            };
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
