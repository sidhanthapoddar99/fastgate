//! What a pass counts of the services that its checks use.
mod inputs;
use super::Run;
use fastgate_cache::Unkeyable;
use fastgate_workspace::config::keys::resource::Bindings;
use fastgate_workspace::config::keys::resource::ResourceDef;
use fastgate_workspace::select::Pattern;
use inputs::Inputs;
pub use inputs::{check_resource_inputs, resource_changes};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

#[derive(Default)]
pub(super) struct Batch {
    pub(super) deferred: Option<DeferredPass>,
    pub(super) common: Option<(PathBuf, [u8; 32])>,
    private: Option<PathBuf>,
    facts: BTreeMap<String, Result<Proof, String>>,
}

type ServiceNode<'l> = (&'l ResourceDef, Vec<(&'l String, Option<String>)>);

struct Proof {
    digest: String,
    /// The files that it says it reads.
    reads: Vec<Pattern>,
    files: Vec<PathBuf>,
    /// The services whose commands name a folder.
    folders: Vec<Inputs>,
    /// Container CLI (`docker`/`podman`) when a command uses an unpinned image.
    moving_container: Option<&'static str>,
}

impl Run<'_> {
    pub(super) fn observe_resources<'a>(&mut self, targets: impl Iterator<Item = &'a str>) {
        if self.loaded.project.resource.is_empty() {
            return;
        }
        // Refresh only this observation's consumers. A hit can be checked
        // again while an unrelated miss still has to start its services.
        let names: BTreeSet<_> = targets
            .filter_map(|name| self.loaded.config.runs.get(name))
            .flat_map(|run| &run.resources)
            .collect();
        for name in names {
            let proof = self.observe_service(name);
            self.resources.facts.insert(name.clone(), proof);
        }
    }

    /// Whether the check `target`, which has a key, starts with the service `name` as the key counts
    /// it.
    pub(crate) fn still_known(&self, target: &str, name: &str) -> Result<(), String> {
        let Some(pending) = self.pending.get(target) else {
            return Ok(());
        };
        let proof = self.resources.facts.get(name);
        let proof = proof.and_then(|known| known.as_ref().ok());
        let digest = &proof.ok_or("resource evidence expired")?.digest;
        let fact = format!("resource {name}");
        let mut facts = pending.before.facts().iter();
        match facts.any(|(key, counted)| *key == fact && counted == digest) {
            true => Ok(()),
            false => Err("resource identity moved after lookup".into()),
        }
    }

    /// What a service counts for a pass: its lines, the files it reads and what its lines name, the
    /// variables of the shell that it sees, and the same of the services it depends on. The ports,
    /// names and folders that it got do not count, because each run has others.
    fn observe_service(&self, name: &str) -> Result<Proof, String> {
        let loaded = self.loaded;
        let spec = &loaded.project.resource[name].value;
        let lives = self.service_graph(name)?;
        let mut files = Vec::new();
        let mut reads = Vec::new();
        let mut folders = Vec::new();
        let mut moving_container = None;
        let excluded = self.resources.private.as_deref().map(|p| loaded.root.join(p));
        for (other, ..) in &lives {
            let inputs = Inputs::new(&loaded.root, other);
            if inputs.moving {
                return Err("moving external input has no pinned version".into());
            }
            moving_container = moving_container.or(inputs.moving_container);
            let mut named = inputs.files(&loaded.root)?;
            if let Some(private) = &excluded {
                named.retain(|file| !file.starts_with(private));
            }
            files.extend(named);
            let until = super::snapshot::until();
            let private = self.resources.private.as_deref();
            let explicit = fastgate_cache::declared::explicit_inputs(
                &loaded.root,
                &inputs.reads,
                until,
                private,
            )
            .map_err(|why| why.0)?;
            files.extend(explicit.into_iter().map(|path| loaded.root.join(path)));
            reads.extend(other.input_patterns(&loaded.root));
            if inputs.has_folders(&loaded.root) {
                folders.push(inputs);
            }
        }
        let state = (3u8, spec, lives);
        let data = serde_json::to_vec(&state).map_err(|_| "cannot encode resource facts")?;
        let digest = self.answers.keys().for_result(&Sha256::digest(data).into());
        Ok(Proof {
            digest: fastgate_base::hex::encode(digest),
            reads,
            files,
            folders,
            moving_container,
        })
    }

    fn service_graph<'l>(&'l self, name: &'l str) -> Result<Vec<ServiceNode<'l>>, String> {
        let mut before = vec![name];
        let mut seen = BTreeSet::new();
        let mut lives = Vec::new();
        while let Some(name) = before.pop() {
            if !seen.insert(name) {
                continue;
            }
            let spec = &self.loaded.project.resource[name].value;
            if spec.cache.is_some() {
                return Err("cache: never".into());
            }
            let service = spec.service.as_ref().ok_or("it is no service")?;
            if service.env.contains_key("PATH") {
                return Err("sets its own `PATH`".into());
            }
            let kept = service
                .keep
                .iter()
                .map(|name| (name, std::env::var(name).ok()));
            lives.push((spec, kept.collect()));
            before.extend(service.depends_on.iter().map(|other| other.value.as_str()));
        }
        Ok(lives)
    }
}

pub(crate) fn resource_names(
    root: &std::path::Path,
    spec: &ResourceDef,
    vars: &Bindings<'_>,
) -> Vec<PathBuf> {
    let mut inputs = Inputs::new(root, spec);
    inputs.expanded(root, spec, vars);
    inputs.names()
}

/// The files of the folders that the commands of a service name, from the project's main folder.
pub(crate) fn service_folders(
    loaded: &fastgate_workspace::config::Loaded,
    spec: &ResourceDef,
) -> Result<Vec<PathBuf>, String> {
    let (root, inputs) = (&loaded.root, Inputs::new(&loaded.root, spec));
    if !inputs.has_folders(root) {
        return Ok(Vec::new());
    }
    let files = super::looked::files(loaded)?;
    let found = inputs.within(root, &files).into_iter();
    Ok(found
        .filter_map(|path| Some(path.strip_prefix(root).ok()?.to_owned()))
        .collect())
}

/// What the commands that end the service `name` or one of its copies open: the scripts behind them
/// and the folders that they name, from the project's main folder. They run when the checkout may
/// have changed, in a copy of these files.
pub(crate) fn ending_files(
    loaded: &fastgate_workspace::config::Loaded,
    name: &str,
) -> Result<Vec<PathBuf>, String> {
    let mut spec = loaded.project.resource[name].value.clone();
    let Some(service) = &mut spec.service else {
        return Ok(Vec::new());
    };
    // A path in a variable stays the one in the checkout.
    service.env.clear();
    if spec.release.is_none() && spec.stop.is_empty() {
        return Ok(Vec::new());
    }
    (spec.identity, spec.start) = (None, Default::default());
    (spec.prepare, spec.ready) = Default::default();
    let mut files = service_folders(loaded, &spec)?;
    files.extend(super::behind::scripts(loaded, &spec)?);
    Ok(files)
}

impl Batch {
    pub(super) fn new(loaded: &fastgate_workspace::config::Loaded, home: &std::path::Path) -> Self {
        use fastgate_workspace::config::LayerKind;
        let mut batch = Self::default();
        if loaded.project.resource.is_empty() {
            return batch;
        }
        batch.private = crate::resource_command::private_area(&loaded.root, home);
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
        (loaded, seen): (
            &fastgate_workspace::config::Loaded,
            &fastgate_cache::files::Files,
        ),
        has_container_images: bool,
        files: &mut Vec<PathBuf>,
        facts: &mut Vec<(String, String)>,
        beside: &mut super::around::Beside,
    ) -> Result<(), Unkeyable> {
        if bindings.is_empty() {
            return Ok(());
        }
        let excluded = self.private.as_deref().map(|p| loaded.root.join(p));
        let mut ordered = bindings.iter().collect::<Vec<_>>();
        ordered.sort_unstable();
        for name in ordered {
            let value = match self.facts.get(name) {
                Some(Ok(proof)) => proof,
                Some(Err(why)) => return Err(Unkeyable::new(format!("resource `{name}`: {why}"))),
                None => {
                    return Err(Unkeyable::new(format!(
                        "resource `{name}` was not inspected"
                    )));
                }
            };
            if let Some(program) = value.moving_container
                && !has_container_images
            {
                return Err(Unkeyable::new(format!(
                    "resource `{name}`: unpinned `{program}` container image without \
                     `container-images`"
                )));
            }
            files.extend(value.files.iter().cloned());
            for inputs in &value.folders {
                let within = inputs.within(&loaded.root, seen).into_iter();
                files.extend(
                    within.filter(|f| excluded.as_ref().is_none_or(|p| !f.starts_with(p))),
                );
            }
            if self.private.is_none() {
                beside.reads.extend(value.reads.iter().cloned());
            }
            facts.push((format!("resource {name}"), value.digest.clone()));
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
        asked.retain(|(name, _)| {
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
        let decided = self.decide_all(&asked);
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

mod deferred;
pub use deferred::DeferredPass;

/// What a run knows of a resource beside its evidence.
pub(super) struct KnownResource {
    /// Its description in the config. How much memory it got says nothing of the tests, and it can
    /// be learned anew.
    pub(super) settings: String,
    /// Whether another worker's copy served it.
    pub(super) shared: bool,
}

impl Run<'_> {
    /// What the fact `name` tells of a resource, when it is one.
    pub(super) fn resource_of(&self, name: &str) -> Option<KnownResource> {
        let name = name.strip_prefix("resource ")?;
        self.resources.facts.get(name)?.as_ref().ok()?;
        let spec = &self.loaded.project.resource.get(name)?.value;
        let settings = serde_json::to_string(spec);
        let grant = self.languages.resources.map(|(_, grant)| grant);
        Some(KnownResource {
            settings: settings.ok()?,
            shared: grant.is_some_and(|grant| grant.borrowed(name).is_some()),
        })
    }
}
