//! The project-owned service definition, independent of any running instance.

use crate::config::de::Sourced;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum Share {
    #[default]
    PerWorker,
    /// One read-only or self-isolating service per run.
    Run,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum ResourceCache {
    Never,
}

/// An argument list and variables for this command. A worker receives FASTGATE_ID,
/// FASTGATE_COPY, FASTGATE_COPIES, FASTGATE_OWNER_PID, FASTGATE_OWNER_BIRTH,
/// FASTGATE_DIR and FASTGATE_PORT. FASTGATE_IDENTITY holds a verified
/// probe result. FASTGATE_MEMORY holds the resource's `memory` in bytes, when it is set. Write NAME=value lines to FASTGATE_ENV from a foreground start
/// or ready step to supply later steps of this instance and the test.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ResourceCommand {
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub run: Sourced<Vec<String>>,
    #[serde(default)]
    pub env: BTreeMap<String, Sourced<String>>,
    /// Only the last start command can remain under supervision during the test.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<Sourced<bool>>,
}

impl ResourceCommand {
    /// Whether it cannot run without the answer of the identity command.
    pub fn binds_identity(&self) -> bool {
        // With every other value known, only a missing identity stops the expansion.
        let known = Some("");
        let vars = Bindings {
            id: known,
            generation: known,
            dir: known,
            prepared: known,
            port: known,
            output: known,
            memory: Some(0),
            identity: None,
            values: None,
        };
        let env = self.env.values().map(|value| &value.value);
        let mut words = self.run.value.iter().chain(env);
        words.any(|word| vars.expand(word).is_err())
    }
}

/// A whole-suite pytest pool may leave its width to admission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(untagged, deny_unknown_fields)]
pub enum Copies {
    Exact(std::num::NonZeroU32),
    Range {
        #[cfg_attr(feature = "schema", schemars(range(min = 2)))]
        min: u32,
        #[cfg_attr(feature = "schema", schemars(range(min = 2)))]
        max: u32,
    },
}

/// One named test resource. Every binding takes its name from the file stem.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ResourceDef {
    /// All project-relative file inputs. An explicit empty list names none.
    pub inputs: Vec<Sourced<String>>,
    #[serde(default)]
    pub share: Share,
    /// An exact count, or bounds including the pytest controller. Above one, the last ready command reads
    /// FASTGATE_MANIFEST and writes the only values sent to the test.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copies: Option<Sourced<Copies>>,
    /// Maximum live copies of one kept generation across all runs.
    #[serde(rename = "max-copies", skip_serializing_if = "Option::is_none")]
    pub max_copies: Option<Sourced<std::num::NonZeroU32>>,
    /// The most memory each copy, or the kept service, may use, such as `768MiB`. fastgate reserves
    /// this much for it, in place of `container-memory` in the global config, and gives it to every
    /// command as `{memory}` and `FASTGATE_MEMORY`, in bytes. The commands must hold the service
    /// to it.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(regex(pattern = MEMORY_PATTERN)))]
    pub memory: Option<Sourced<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache: Option<ResourceCache>,
    /// Read-only command identifying an immutable external dependency.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identity: Option<ResourceCommand>,
    /// Build seed files under FASTGATE_PREPARED or start a live generation
    /// with a matching release. FASTGATE_GENERATION identifies that service.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prepare: Vec<ResourceCommand>,
    /// Retire a prepared service after all copies stop. Requires prepare and ready.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub release: Option<Sourced<Vec<ResourceCommand>>>,
    #[cfg_attr(feature = "schema", schemars(length(min = 1)))]
    pub start: Sourced<Vec<ResourceCommand>>,
    #[serde(default)]
    pub ready: Vec<ResourceCommand>,
    /// An explicit empty list leaves only supervisor-owned state to retire.
    pub stop: Vec<ResourceCommand>,
    /// What only a service of the new files has. `prepare` holds its `run`, `ready` and `start` its
    /// `ready` and `refresh`, `stop` the `cleanup` of one copy and `release` its own `cleanup`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(skip))]
    pub service: Option<super::service::ServiceDef>,
}

/// Files in this directory can call one another. Every resource depends
/// on the full directory, including files not yet named by a command.
pub const SCRIPTS: &str = ".fastgate/resources/scripts";

impl ResourceDef {
    /// Whether the project has said which files its commands open beside those that they name. An
    /// empty `reads` says it too, and an older resource names them nowhere.
    pub fn says_reads(&self) -> bool {
        let service = self.service.as_ref();
        service.is_none_or(|service| service.has_reads)
    }

    pub fn copies(&self) -> Copies {
        self.copies
            .as_ref()
            .map_or(Copies::Exact(std::num::NonZeroU32::MIN), |n| n.value)
    }

    pub fn fixed_copies(&self) -> Option<u32> {
        match self.copies() {
            Copies::Exact(value) => Some(value.get()),
            Copies::Range { .. } => None,
        }
    }

    pub fn input_patterns(&self, root: &std::path::Path) -> Vec<crate::select::Pattern> {
        use crate::select::Pattern;
        let mut patterns = Vec::with_capacity(self.inputs.len() + 1);
        for file in &self.inputs {
            let mut pattern = Pattern::in_file(file.value.clone(), root);
            if let Some(source) = file.source.location(&file.key) {
                pattern.source = source;
            }
            patterns.push(pattern);
        }
        // A script that a service's command names counts by itself.
        if self.service.is_none() {
            patterns.push(Pattern::in_file(format!("{SCRIPTS}/**"), root));
        }
        patterns
    }

    /// The bytes its `memory` key sets, when it has one.
    pub fn memory(&self) -> Option<u64> {
        self.memory.as_ref().and_then(|text| memory(&text.value))
    }

    /// The placeholders every command of this resource has, whatever its phase.
    pub fn bindings(&self) -> Bindings<'_> {
        Bindings {
            memory: self.memory(),
            values: self.service.as_ref().map(|service| &service.args),
            ..Default::default()
        }
    }

    pub fn supervised(&self) -> bool {
        self.stop.is_empty()
    }

    pub fn generation_commands(&self) -> impl Iterator<Item = &ResourceCommand> {
        self.identity
            .iter()
            .chain(&self.prepare)
            .chain(self.release.iter().flat_map(|commands| &commands.value))
    }

    pub fn commands(&self) -> impl Iterator<Item = &ResourceCommand> {
        self.generation_commands()
            .chain(&self.start.value)
            .chain(&self.ready)
            .chain(&self.stop)
    }
}

/// The only placeholders available to a lifecycle phase. No values are
/// available to an identity probe but the memory size, and stop has no output channel.
#[derive(Clone, Copy, Default)]
pub struct Bindings<'a> {
    pub id: Option<&'a str>,
    pub generation: Option<&'a str>,
    pub dir: Option<&'a str>,
    pub prepared: Option<&'a str>,
    pub port: Option<&'a str>,
    pub output: Option<&'a str>,
    pub identity: Option<&'a str>,
    /// In bytes. Only a resource with a `memory` key has it.
    pub memory: Option<u64>,
    /// The values that a service's `{NAME}` can have. It has no other placeholders.
    pub values: Option<&'a BTreeMap<String, String>>,
}

impl Bindings<'_> {
    pub fn expand(&self, text: &str) -> Result<String, String> {
        super::words::expand(text, |key| {
            if let Some(values) = self.values {
                let value = values.get(key).cloned();
                return value.ok_or_else(|| super::service::no_value(key));
            }
            let value = match key {
                "memory" => {
                    let bytes = self
                        .memory
                        .ok_or("`{memory}` needs the resource's `memory` key")?;
                    return Ok(bytes.to_string());
                }
                "id" => self.id,
                "generation" => self.generation,
                "dir" => self.dir,
                "prepared" => self.prepared,
                "port" => self.port,
                "output" => self.output,
                "identity" => self.identity,
                _ => None,
            };
            let value = value.ok_or("unknown or unavailable resource placeholder")?;
            Ok(value.to_owned())
        })
    }
}

/// The form of a memory size above zero.
#[cfg(feature = "schema")]
const MEMORY_PATTERN: &str = r"^([1-9][0-9]*(\.[0-9]+)?|0\.[0-9]*[1-9][0-9]*)(KiB|MiB|GiB|TiB)$";

/// Machine-wide cap, separate from the image and the consumer's environment.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Limits {
    /// A positive binary size such as 512MiB. Defaults to 3GiB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(regex(pattern = MEMORY_PATTERN))
    )]
    pub container_memory: Option<String>,
}

pub(crate) fn memory(text: &str) -> Option<u64> {
    use fastgate_base::amount::{Amount, Unit, parse};
    match parse(text, Unit::Memory).ok()? {
        Amount::Count(bytes) if bytes > 0 => Some(bytes),
        _ => None,
    }
}

impl crate::config::keys::project::ProjectFile {
    /// `names` and every service reached through `service.depends_on`, each once, keeping the
    /// requested order.
    pub fn service_closure<'a>(&'a self, names: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
        fn visit<'a>(
            project: &'a crate::config::keys::project::ProjectFile,
            name: &str,
            seen: &mut std::collections::BTreeSet<&'a str>,
            out: &mut Vec<&'a str>,
        ) {
            let Some((key, at)) = project.resource.get_key_value(name) else {
                return;
            };
            if !seen.insert(key.as_str()) {
                return;
            }
            out.push(key.as_str());
            if let Some(service) = &at.value.service {
                for dep in &service.depends_on {
                    visit(project, &dep.value, seen, out);
                }
            }
        }
        let mut seen = std::collections::BTreeSet::new();
        let mut out = Vec::new();
        for name in names {
            visit(self, name, &mut seen, &mut out);
        }
        out
    }
}

impl crate::config::Loaded {
    /// How many cases of `run` may run at once. Each takes one place in each private service: a kept
    /// service has the places it is configured for, and `copies` cases can hold a service that
    /// starts anew for each of them.
    pub fn case_limit(&self, run: &crate::config::Run, copies: u32) -> u32 {
        let cap = (!run.kind.parallel()).then_some(1);
        run.resources
            .iter()
            .filter_map(|name| {
                let spec = &self.project.resource[name].value;
                if let Some(service) = &spec.service {
                    return service.places().map(std::num::NonZeroU32::get);
                }
                if spec.share == Share::Run {
                    return None;
                }
                if spec.release.is_none() {
                    return Some(copies);
                }
                spec.max_copies.as_ref().map(|v| v.value.get())
            })
            .chain(cap)
            .min()
            .unwrap_or(u32::MAX)
    }

    /// The memory of the services that each case of `run` starts anew, or 0 when it starts none or
    /// runs one case at a time.
    pub fn case_services(&self, run: &crate::config::Run) -> u64 {
        if !run.kind.case_resources() || self.case_limit(run, u32::MAX) == 1 {
            return 0;
        }
        let anew = run.resources.iter().filter(|name| {
            let spec = &self.project.resource[*name].value;
            spec.share == Share::PerWorker && spec.release.is_none() && spec.service.is_none()
        });
        anew.fold(0, |sum, name| {
            u64::saturating_add(sum, self.resource_memory(name))
        })
    }

    /// Fail before cache lookup as well as before launch.
    pub fn resource_shape(&self, run: &crate::config::Run) -> Result<(), &'static str> {
        use super::service::Refresh;
        // What a service gives a whole group is no more than variables, which any launch takes.
        let mut names = run.resources.iter().map(|name| self.service(name));
        if names.all(|service| service.is_some_and(|s| s.refresh != Refresh::EachTest)) {
            return Ok(());
        }
        if run.kind.case_resources() {
            if self.copy_width(run) > 1 {
                return Err("this runner takes one copy per case");
            }
        } else if !run.kind.whole_resource_launch() {
            return Err("this launch is not yet supported");
        }
        Ok(())
    }

    /// Every service in `names`, together with every service reached through `depends-on`.
    pub fn resource_closure(&self, names: &[String]) -> Vec<String> {
        self.project
            .service_closure(names.iter().map(String::as_str))
            .into_iter()
            .map(str::to_owned)
            .collect()
    }

    /// Whether `run` uses a service (directly or via `depends-on`) that other targets of a run use
    /// too.
    pub fn borrows_shared(&self, run: &crate::config::Run) -> bool {
        self.project
            .service_closure(run.resources.iter().map(String::as_str))
            .into_iter()
            .any(|name| self.project.resource[name].value.share == Share::Run)
    }

    /// Bounds include the controller. Only one private pool may be bound.
    pub fn copy_range(&self, run: &crate::config::Run) -> Option<(u32, u32)> {
        self.ranged(run).map(|(_, range)| range)
    }

    /// One command uses all its private resources at the same worker width.
    pub fn copy_width(&self, run: &crate::config::Run) -> u32 {
        if let Some(width) = run.kind.suite().and_then(|s| s.pytest_batch_width()) {
            return width;
        }
        run.resources
            .iter()
            .filter(|name| self.service(name).is_none())
            .filter_map(|name| self.project.resource[name].value.fixed_copies())
            .max()
            .unwrap_or(1)
    }

    /// What each copy of the resource `name`, or its kept service, is charged: its own `memory`,
    /// or the machine's `container-memory` when it sets none.
    pub fn resource_memory(&self, name: &str) -> u64 {
        let spec = &self.project.resource[name].value;
        let set = self.set_container_memory();
        spec.service_memory(set)
            .or_else(|| spec.memory())
            .or(set)
            .unwrap_or(1 << 30)
    }

    /// The memory of each worker's copy in the ranged pool of `run`, when it binds one.
    pub fn pool_memory(&self, run: &crate::config::Run) -> Option<u64> {
        self.ranged(run).map(|(name, _)| self.resource_memory(name))
    }

    fn ranged<'a>(&self, run: &'a crate::config::Run) -> Option<(&'a str, (u32, u32))> {
        run.resources
            .iter()
            .find_map(|name| match self.project.resource[name].value.copies() {
                Copies::Range { min, max } => Some((name.as_str(), (min, max))),
                Copies::Exact(_) => None,
            })
    }

    pub fn container_memory(&self) -> u64 {
        self.set_container_memory().unwrap_or(1 << 30)
    }

    /// The global layer has already rejected invalid amounts.
    fn set_container_memory(&self) -> Option<u64> {
        self.layers
            .iter()
            .filter(|layer| layer.kind == crate::config::LayerKind::Global)
            .find_map(|layer| layer.tree.at(&["resources", "container-memory"]))
            .and_then(|node| {
                crate::config::de::read::<String>(
                    node,
                    "resources.container-memory",
                    &Default::default(),
                )
            })
            .and_then(|text| memory(&text))
    }
}

#[cfg(test)]
mod closure_tests {
    use crate::config::{Find, LoadOptions, load};

    /// Row 12: a per-worker (`refresh: each-test`) service that `depends-on` a shared service
    /// still causes `borrows_shared` to return `true` and `resource_closure` to include both.
    #[test]
    fn a_service_depending_on_a_shared_service_borrows_shared() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let put = |rel: &str, text: &str| {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        put(".fastgate/fastgate.yaml", "checks: { fail-fast: false }\n");
        put(
            ".fastgate/resources/svc.yaml",
            "services:\n  \
             shared_db:\n    run: ['true']\n    cleanup: ['true']\n    reads: []\n  \
             worker_api:\n    depends-on: [shared_db]\n    run: ['true']\n    cleanup: ['true']\n    \
             reads: []\n    refresh:\n      run: ['true']\n      cleanup: ['true']\n",
        );
        put(
            ".fastgate/boundaries/app.yaml",
            "paths: ['**']\ncustom:\n  \
             t:\n    type: test\n    run: ['true']\n    reads: []\n    \
             resources:\n      - svc.worker_api: { refresh: true }\n",
        );
        let loaded = load(&LoadOptions::files_only(Find::Upward(root.into()))).unwrap();
        let run = &loaded.config.runs["app.t"];
        assert!(
            loaded.borrows_shared(run),
            "transitive shared_db must count"
        );
        let closure = loaded.resource_closure(&run.resources);
        assert!(closure.iter().any(|s| s == "svc.shared_db"), "{closure:?}");
        assert!(
            closure.iter().any(|s| s.starts_with("svc.worker_api")),
            "{closure:?}"
        );
    }
}
