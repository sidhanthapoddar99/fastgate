//! A command resource needs fresh evidence before any consumer can reuse a pass.
mod inputs;
use super::Run;
use super::tools::manager_choice;
use crate::resource_command::{Lookup, command, environment, identity, program};
use fastgate_cache::Unkeyable;
use fastgate_workspace::config::keys::resource::Bindings;
use fastgate_workspace::config::keys::resource::ResourceDef;
use inputs::Inputs;
pub use inputs::{check_resource_inputs, resource_changes};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

#[derive(Default)]
pub(super) struct Batch {
    pub(super) deferred: Option<DeferredPass>,
    pub(super) common: Option<(PathBuf, [u8; 32])>,
    private: Option<PathBuf>,
    facts: BTreeMap<String, Result<Proof, String>>,
    inputs: BTreeMap<String, Inputs>,
}

struct Proof {
    digest: String,
    identity: Option<String>,
    files: Vec<PathBuf>,
    /// The services whose commands name a folder.
    folders: Vec<Inputs>,
    /// Input globs of this service and every service it depends on.
    reads: Vec<fastgate_workspace::select::Pattern>,
}

impl Run<'_> {
    pub(super) fn observe_resources<'a>(&mut self, targets: impl Iterator<Item = &'a str>) {
        if self.loaded.project.resource.is_empty() {
            return;
        }
        // Refresh only this observation's consumers. A hit can be checked
        // again while an unrelated miss still needs its launch identity.
        let names: BTreeSet<_> = targets
            .filter_map(|name| self.loaded.config.runs.get(name))
            .flat_map(|run| &run.resources)
            .collect();
        for name in names {
            let spec = &self.loaded.project.resource[name].value;
            let root = &self.loaded.root;
            self.resources
                .inputs
                .entry(name.clone())
                .or_insert_with(|| Inputs::new(root, spec));
            let proof = self.observe_resource(name, spec, &self.resources.inputs[name]);
            self.resources.facts.insert(name.clone(), proof);
        }
    }

    pub(crate) fn launch_identity(&self, target: &str, name: &str) -> Result<Option<&str>, String> {
        let Some(pending) = self.pending.get(target) else {
            return Ok(None);
        };
        let proof = self
            .resources
            .facts
            .get(name)
            .and_then(|v| v.as_ref().ok())
            .ok_or("resource evidence expired")?;
        if !pending
            .before
            .facts()
            .iter()
            .any(|(key, digest)| key == &format!("resource {name}") && digest == &proof.digest)
        {
            return Err("resource identity moved after lookup".into());
        }
        Ok(proof.identity.as_deref())
    }

    fn resource_tools(
        &self,
        spec: &ResourceDef,
        env: &BTreeMap<String, String>,
        identity: Option<&str>,
    ) -> Result<Vec<String>, String> {
        let until = super::snapshot::until();
        let mut paths = BTreeSet::new();
        let vars = Bindings {
            identity,
            ..spec.bindings()
        };
        for cmd in spec.commands() {
            self.add_tools(cmd, env, vars, until, &mut paths)?;
        }
        paths
            .into_iter()
            .map(|p| {
                p.into_os_string()
                    .into_string()
                    .map_err(|_| "invalid resource interpreter path".into())
            })
            .collect()
    }

    fn add_tools(
        &self,
        cmd: &fastgate_workspace::config::keys::resource::ResourceCommand,
        env: &BTreeMap<String, String>,
        vars: Bindings<'_>,
        until: std::time::Instant,
        paths: &mut BTreeSet<PathBuf>,
    ) -> Result<(), String> {
        use fastgate_cache::declared;
        let root = &self.loaded.root;
        let lookup = Lookup::new(cmd, env, &vars)?;
        let effective: Vec<_> = lookup
            .env
            .iter()
            .map(|(k, v)| (k.into(), v.into()))
            .collect();
        let answers = &self.answers;
        let ask = |manager: &Path, name: &str| {
            manager_choice((manager, name), root, |query| {
                answers.ask(query, &effective, &lookup.env)
            })
        };
        let which = lookup.which(&ask);
        let managers = Mutex::default();
        let which = declared::noting(&which, &managers);
        let search = declared::search(&effective);
        let words = crate::resource_command::evidence_words(cmd, &vars);
        let mut tools = super::inner_tools(root, &search, &words)?;
        // The step starts the first file its search finds. Behind a stand-in that starts nothing
        // here, only the name leads on to the program.
        paths.insert(PathBuf::from(program(root, cmd, env, &vars)?));
        tools.insert(cmd.run.value[0].clone());
        for name in tools {
            let chain = declared::interpreter_chain(&name, until, |name| {
                declared::program(root, &search, name, &which)
            })
            .map_err(|e| e.0)?;
            paths.extend(chain);
        }
        drop(which);
        paths.extend(
            managers
                .into_inner()
                .unwrap_or_else(PoisonError::into_inner),
        );
        Ok(())
    }

    fn observe_identity(
        &self,
        spec: &ResourceDef,
        env: &BTreeMap<String, String>,
    ) -> Result<Option<String>, String> {
        let root = &self.loaded.root;
        spec.identity
            .as_ref()
            .map(|cmd| {
                let (_, grant) = self
                    .languages
                    .resources
                    .ok_or("identity requires an admitted worker")?;
                if grant.cancelled() {
                    return Err("identity requires an active worker".into());
                }
                let vars = spec.bindings();
                let probe = command(root, cmd, &program(root, cmd, env, &vars)?, env, &vars)?;
                let check = grant.probe_check()?;
                let capture =
                    fastgate_exec::process::capture::Session::under(None, |p| grant.scratch(p))
                        .map_err(|_| "cannot supervise resource identity")?;
                identity(
                    &probe,
                    &capture,
                    std::time::Duration::from_secs(10),
                    &*check,
                )?
                .map_err(|_| "resource identity must return one nonempty line".to_string())
            })
            .transpose()
    }

    /// What a service counts for a pass: its lines, the files it reads and what its lines name, the
    /// variables of the shell that it sees, and the same of the services it depends on. The ports,
    /// names and folders that it got do not count, because each run has others.
    fn observe_service(&self, name: &str, spec: &ResourceDef) -> Result<Proof, String> {
        let loaded = self.loaded;
        let mut files = Vec::new();
        let mut before = vec![name];
        let mut seen = BTreeSet::new();
        let mut lives = Vec::new();
        while let Some(name) = before.pop() {
            if !seen.insert(name) {
                continue;
            }
            let spec = &loaded.project.resource[name].value;
            if spec.cache.is_some() {
                return Err("cache: never".into());
            }
            let service = spec
                .service
                .as_ref()
                .ok_or("a service depends on no service")?;
            let kept = service
                .keep
                .iter()
                .map(|name| (name, std::env::var(name).ok()));
            lives.push((spec, kept.collect::<Vec<_>>()));
            before.extend(service.depends_on.iter().map(|other| other.value.as_str()));
        }
        let mut folders = Vec::new();
        let mut all_reads = Vec::new();
        for (other, ..) in &lives {
            let inputs = Inputs::new(&loaded.root, other);
            files.extend(inputs.files(&loaded.root)?);
            let until = super::snapshot::until();
            let private = self.resources.private.as_deref();
            let reads = fastgate_cache::declared::explicit_inputs(
                &loaded.root,
                &inputs.reads,
                until,
                private,
            );
            let reads = reads.map_err(|why| why.0)?;
            files.extend(reads.into_iter().map(|path| loaded.root.join(path)));
            all_reads.extend(inputs.reads.iter().cloned());
            if inputs.has_folders(&loaded.root) {
                folders.push(inputs);
            }
        }
        let state = (3u8, spec, lives);
        let data = serde_json::to_vec(&state).map_err(|_| "cannot encode resource facts")?;
        let digest = self.answers.keys().for_result(&Sha256::digest(data).into());
        Ok(Proof {
            digest: fastgate_base::hex::encode(digest),
            identity: None,
            files,
            folders,
            reads: all_reads,
        })
    }

    fn observe_resource(
        &self,
        name: &str,
        spec: &ResourceDef,
        inputs: &Inputs,
    ) -> Result<Proof, String> {
        if spec.cache.is_some() {
            return Err("cache: never".into());
        }
        if spec.service.is_some() {
            return self.observe_service(name, spec);
        }
        if inputs.moving && spec.identity.is_none() {
            return Err("moving external input has no identity".into());
        }
        let root = &self.loaded.root;
        let env = environment();
        let identity = self.observe_identity(spec, &env)?;
        let mut files = if let Some(value) = identity.as_deref() {
            let mut expanded = inputs.clone();
            expanded.expanded(
                root,
                spec,
                &Bindings {
                    identity: Some(value),
                    ..spec.bindings()
                },
            );
            expanded.files(root)?
        } else {
            inputs.files(root)?
        };
        // Under an in-project home, keep the service's journal and handles
        // out of checkout globs. Snapshot the same paths cleanup will verify.
        if let Some(private) = self.resources.private.as_deref() {
            let excluded = root.join(private);
            files.retain(|file| !file.starts_with(&excluded));
            let paths = fastgate_cache::declared::explicit_inputs(
                root,
                &inputs.reads,
                super::snapshot::until(),
                Some(private),
            )
            .map_err(|e| e.0)?;
            files.extend(paths.into_iter().map(|path| root.join(path)));
        }
        let programs = self.resource_tools(spec, &env, identity.as_deref())?;
        files.extend(programs.iter().map(PathBuf::from));
        let state = (
            2u8,
            &identity,
            std::env::consts::OS,
            std::env::consts::ARCH,
            spec,
            portable::settings(root, &env, &programs),
            self.loaded.resource_memory(name),
        );
        let data = serde_json::to_vec(&state).map_err(|_| "cannot encode resource facts")?;
        let digest = fastgate_base::hex::encode(
            self.answers.keys().for_result(&Sha256::digest(data).into()),
        );
        Ok(Proof {
            digest,
            identity,
            files,
            folders: Vec::new(),
            reads: inputs.reads.clone(),
        })
    }
}

pub(crate) fn preparation_inputs(
    root: &std::path::Path,
    spec: &ResourceDef,
    vars: &Bindings<'_>,
) -> (Vec<PathBuf>, bool) {
    // A live generation retains the same named files used by each
    // copy's stop plan, including literal arguments of start and ready.
    if spec.release.is_some() {
        let mut inputs = Inputs::new(root, spec);
        inputs.expanded(root, spec, vars);
        return (inputs.names(), inputs.moving);
    }
    let mut inputs = Inputs::default();
    inputs.include(root, spec.generation_commands(), vars);
    let names = inputs.names();
    // A moving fetch anywhere in the lifecycle defeats both caches.
    if vars.identity.is_none() && !inputs.moving {
        inputs.include(
            root,
            spec.start.value.iter().chain(&spec.ready).chain(&spec.stop),
            vars,
        );
    }
    (names, inputs.moving)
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
        files: &mut Vec<PathBuf>,
        facts: &mut Vec<(String, String)>,
        beside: &mut super::around::Beside,
    ) -> Result<(), Unkeyable> {
        if bindings.is_empty() {
            return Ok(());
        }
        let mut ordered = bindings.iter().collect::<Vec<_>>();
        ordered.sort_unstable();
        for name in ordered {
            let value = match self.facts.get(name) {
                Some(Ok(digest)) => digest,
                Some(Err(why)) => return Err(Unkeyable::new(format!("resource `{name}`: {why}"))),
                None => {
                    return Err(Unkeyable::new(format!(
                        "resource `{name}` was not inspected"
                    )));
                }
            };
            // A comment in its file changes nothing that a service does, and its lines count above.
            if loaded.service(name).is_none() {
                files.push(loaded.root.join(loaded.resource_path(name)));
            }
            files.extend(value.files.iter().cloned());
            for inputs in &value.folders {
                files.extend(inputs.within(&loaded.root, seen));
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
        let asked = self.placed(asked);
        let decided = self.decide_batch(&asked, &BTreeSet::new(), || {});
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
mod portable;
pub use deferred::DeferredPass;
pub(crate) use portable::settings as portable_settings;

/// What a run knows of a resource beside its evidence.
pub(super) struct KnownResource<'r> {
    pub(super) identity: Option<&'r str>,
    /// Its description in the config, and the memory that it may take.
    pub(super) settings: String,
    /// Whether another worker's copy served it.
    pub(super) shared: bool,
}

impl Run<'_> {
    /// What the fact `name` tells of a resource, when it is one.
    pub(super) fn resource_of(&self, name: &str) -> Option<KnownResource<'_>> {
        let name = name.strip_prefix("resource ")?;
        let proof = self.resources.facts.get(name)?.as_ref().ok()?;
        let spec = &self.loaded.project.resource.get(name)?.value;
        // How much memory a service got says nothing of the tests, and it can be learned anew.
        let memory = spec
            .service
            .is_none()
            .then(|| self.loaded.resource_memory(name));
        let settings = serde_json::to_string(&(spec, memory));
        let grant = self.languages.resources.map(|(_, grant)| grant);
        Some(KnownResource {
            identity: proof.identity.as_deref(),
            settings: settings.ok()?,
            shared: grant.is_some_and(|grant| grant.borrowed(name).is_some()),
        })
    }
}
