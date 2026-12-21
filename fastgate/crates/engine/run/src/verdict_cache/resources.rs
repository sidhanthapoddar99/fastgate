//! A command resource needs fresh evidence before any consumer can reuse a pass.
mod inputs;
use super::Run;
use fastgate_cache::Unkeyable;
use fastgate_workspace::config::keys::resource::{ResourceCommand, ResourceDef};
use inputs::Inputs;
pub use inputs::{check_resource_inputs, resource_changes};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(super) struct Batch {
    pub(super) common: Option<(PathBuf, [u8; 32])>,
    facts: BTreeMap<String, Result<Proof, String>>,
    inputs: BTreeMap<String, Inputs>,
}

struct Proof {
    digest: String,
    files: Vec<PathBuf>,
    programs: Vec<String>,
}

const PASS: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "TMPDIR",
    "LANG",
    "LC_ALL",
    "LC_COLLATE",
    "LC_CTYPE",
    "TZ",
];

fn environment() -> BTreeMap<String, String> {
    PASS.iter()
        .filter_map(|k| std::env::var(k).ok().map(|v| (k.to_string(), v)))
        .collect()
}

impl Run<'_> {
    pub(super) fn observe_resources<'a>(&mut self, targets: impl Iterator<Item = &'a str>) {
        if self.loaded.project.resource.is_empty() {
            return;
        }
        self.resources.facts.clear();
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
            let proof = self.observe_resource(spec, &self.resources.inputs[name]);
            self.resources.facts.insert(name.clone(), proof);
        }
    }

    fn observe_resource(&self, spec: &ResourceDef, inputs: &Inputs) -> Result<Proof, String> {
        if spec.cache.is_some() {
            return Err("cache: never".into());
        }
        if inputs.moving && spec.identity.is_none() {
            return Err("moving external input has no identity".into());
        }
        let root = &self.loaded.root;
        let files = inputs.files(root)?;
        let env = environment();
        let programs = programs(root, spec, &env)?;
        let identity = spec
            .identity
            .as_ref()
            .map(|cmd| {
                let (_, grant) = self
                    .languages
                    .resources
                    .ok_or("identity requires an admitted worker")?;
                if grant.cancelled() {
                    return Err("identity requires an active worker".into());
                }
                identity(root, cmd, &programs[0], &env)
            })
            .transpose()?;
        let state = (
            1u8,
            &identity,
            std::env::consts::OS,
            std::env::consts::ARCH,
            spec,
            portable::settings(root, &env, &programs),
            self.loaded.container_memory(),
        );
        let data = serde_json::to_vec(&state).map_err(|_| "cannot encode resource facts")?;
        let digest = fastgate_base::hex::encode(
            self.answers.keys().for_result(&Sha256::digest(data).into()),
        );
        Ok(Proof {
            digest,
            files,
            programs,
        })
    }
}

fn identity(
    root: &Path,
    cmd: &ResourceCommand,
    program: &str,
    env: &BTreeMap<String, String>,
) -> Result<String, String> {
    use fastgate_exec::process::capture::Session;
    let mut command = std::process::Command::new(program);
    let literal = |s: &str| s.replace("{{", "{").replace("}}", "}");
    // The supervisor rebuilds a command from get_envs(), which omits env_clear().
    for (name, _) in std::env::vars_os() {
        command.env_remove(name);
    }
    command
        .current_dir(root)
        .envs(env)
        .envs(cmd.env.iter().map(|(k, v)| (k, literal(&v.value))))
        .args(cmd.run.value.iter().skip(1).map(|s| literal(s)));
    let session =
        Session::under(None, |_| Ok(())).map_err(|_| "cannot supervise resource identity")?;
    let out = session
        .run(&command, std::time::Duration::from_secs(10), 16384)
        .map_err(|_| "resource identity failed or exceeded its limit")?;
    let value = out
        .stdout
        .strip_suffix("\r\n")
        .or_else(|| out.stdout.strip_suffix('\n'))
        .unwrap_or(&out.stdout);
    if out.code != Some(0) || value.is_empty() || value.contains(['\0', '\r', '\n']) {
        return Err("resource identity must return one nonempty line".into());
    }
    Ok(value.to_owned())
}

fn programs(
    root: &Path,
    spec: &ResourceDef,
    env: &BTreeMap<String, String>,
) -> Result<Vec<String>, String> {
    spec.commands()
        .map(|cmd| {
            let tool = &cmd.run.value[0];
            let search = cmd
                .env
                .get("PATH")
                .map(|v| &v.value)
                .or_else(|| env.get("PATH"))
                .ok_or("unknown command PATH")?;
            let path = fastgate_base::executable::which(root, search.as_ref(), tool)
                .ok_or_else(|| format!("could not locate resource command `{tool}`"))?;
            path.into_os_string()
                .into_string()
                .map_err(|_| "resource command path is not UTF-8".into())
        })
        .collect()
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
                Some(Err(why)) => return Err(Unkeyable(format!("resource `{name}`: {why}"))),
                None => return Err(Unkeyable(format!("resource `{name}` was not inspected"))),
            };
            files.push(loaded.root.join(loaded.resource_path(name)));
            files.extend(value.files.iter().cloned());
            beside.required.extend(value.programs.iter().cloned());
            beside.reads.extend(self.inputs[name].reads.iter().cloned());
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

mod portable;
