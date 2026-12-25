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

/// An argument list and variables for this command. It gets the folder of its instance in
/// FASTGATE_DIR and the memory that the service may use, in bytes, in FASTGATE_MEMORY. A command can
/// write NAME=value lines to FASTGATE_ENV for the later commands of this instance and the test.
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

/// One named test resource. Every binding takes its name from the file stem.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ResourceDef {
    /// All project-relative file inputs. An explicit empty list names none.
    pub inputs: Vec<Sourced<String>>,
    #[serde(default)]
    pub share: Share,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache: Option<ResourceCache>,
    /// What starts the service, once for all who share it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prepare: Vec<ResourceCommand>,
    /// Retire a prepared service after all copies stop.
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
    /// empty `reads` says it too.
    pub fn says_reads(&self) -> bool {
        let service = self.service.as_ref();
        service.is_none_or(|service| service.has_reads)
    }

    pub fn input_patterns(&self, root: &std::path::Path) -> Vec<crate::select::Pattern> {
        use crate::select::Pattern;
        let mut patterns = Vec::with_capacity(self.inputs.len());
        for file in &self.inputs {
            let mut pattern = Pattern::in_file(file.value.clone(), root);
            if let Some(source) = file.source.location(&file.key) {
                pattern.source = source;
            }
            patterns.push(pattern);
        }
        patterns
    }

    /// The placeholders every command of this resource has, whatever its phase.
    pub fn bindings(&self) -> Bindings<'_> {
        Bindings {
            values: self.service.as_ref().map(|service| &service.args),
            ..Default::default()
        }
    }

    pub fn supervised(&self) -> bool {
        self.stop.is_empty()
    }

    pub fn generation_commands(&self) -> impl Iterator<Item = &ResourceCommand> {
        self.prepare
            .iter()
            .chain(self.release.iter().flat_map(|commands| &commands.value))
    }

    pub fn commands(&self) -> impl Iterator<Item = &ResourceCommand> {
        self.generation_commands()
            .chain(&self.start.value)
            .chain(&self.ready)
            .chain(&self.stop)
    }
}

/// What a command of a lifecycle phase is given. A stop command has no output channel.
#[derive(Clone, Copy, Default)]
pub struct Bindings<'a> {
    pub dir: Option<&'a str>,
    pub output: Option<&'a str>,
    /// In bytes.
    pub memory: Option<u64>,
    /// The values that `{NAME}` can have.
    pub values: Option<&'a BTreeMap<String, String>>,
}

impl Bindings<'_> {
    pub fn expand(&self, text: &str) -> Result<String, String> {
        super::words::expand(text, |key| {
            let value = self.values.and_then(|values| values.get(key));
            value.cloned().ok_or_else(|| super::service::no_value(key))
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
    /// How many cases of `run` may run at once. Each takes one of the places that a service is
    /// configured for.
    pub fn case_limit(&self, run: &crate::config::Run) -> u32 {
        let cap = (!run.kind.parallel()).then_some(1);
        run.resources
            .iter()
            .filter_map(|name| self.service(name)?.places())
            .map(std::num::NonZeroU32::get)
            .chain(cap)
            .min()
            .unwrap_or(u32::MAX)
    }

    /// Fail before cache lookup as well as before launch.
    pub fn resource_shape(&self, run: &crate::config::Run) -> Result<(), &'static str> {
        use super::service::Refresh;
        // What a service gives a whole group is no more than variables, which any launch takes.
        let mut names = run.resources.iter().map(|name| self.service(name));
        if names.all(|service| service.is_some_and(|s| s.refresh != Refresh::EachTest)) {
            return Ok(());
        }
        if run.kind.case_resources() || run.kind.whole_resource_launch() {
            return Ok(());
        }
        Err("this launch is not yet supported")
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

    /// What the service `name` is charged: the machine's `container-memory`, or fastgate's own
    /// number without one, raised when an earlier start of this service was killed for memory.
    pub fn resource_memory(&self, name: &str) -> u64 {
        let spec = &self.project.resource[name].value;
        let set = self.set_container_memory();
        let base = spec.service_memory(set).or(set).unwrap_or(1 << 30);
        if spec.service.is_some() && spec.prepare.is_empty() {
            return base;
        }
        let remembered = self
            .service_memory
            .get(self.shown(name))
            .copied()
            .unwrap_or(0);
        base.max(remembered)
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
