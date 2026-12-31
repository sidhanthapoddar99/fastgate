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
    /// The service behind these commands. `prepare` holds its `run`, `start` its `refresh`,
    /// `stop` the cleanup of one copy and `release` the cleanup of the service.
    #[cfg_attr(feature = "schema", schemars(skip))]
    pub service: super::service::ServiceDef,
}

/// Files in this directory can call one another. Every resource depends
/// on the full directory, including files not yet named by a command.
pub const SCRIPTS: &str = ".fastgate/resources/scripts";

impl ResourceDef {
    /// Whether fastgate can identify and measure a local container for this service: it stays up
    /// behind a `release` command and asks for a generated `name`.
    pub fn measurable(&self) -> bool {
        self.release.is_some()
            && self
                .service
                .request
                .values()
                .any(|kind| kind.value == super::recipe::Requested::Name)
    }

    /// Whether the project has said which files its commands open beside those that they name. An
    /// empty `reads` says it too.
    pub fn says_reads(&self) -> bool {
        self.service.has_reads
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
            values: Some(&self.service.args),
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
pub(super) const MEMORY_PATTERN: &str =
    r"^([1-9][0-9]*(\.[0-9]+)?|0\.[0-9]*[1-9][0-9]*)(KiB|MiB|GiB|TiB)$";

/// Machine-wide cap, separate from the image and the consumer's environment.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, Default)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Limits {
    /// A positive binary size such as 512MiB. Defaults to 3GiB, or a quarter of the machine's memory (3GiB to 6GiB) for a measurable local service while reserving 3GiB until ten runs are measured.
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
            for dep in &at.value.service.depends_on {
                visit(project, &dep.value, seen, out);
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

/// The default hard limit of a non-measurable service, and the initial reservation of a service
/// before ten runs teach the queue a smaller one.
pub const DEFAULT_SERVICE_MEMORY: u64 = 3 << 30;

/// One service's memory amounts from its lease or, before admission, its history.
#[derive(Debug, Default)]
pub struct ServiceMemory {
    /// The default hard limit from this computer's memory before any kill, for a measurable
    /// service.
    pub start: Option<u64>,
    pub limit: Option<u64>,
    pub reservation: Option<u64>,
    /// The reservation before ten runs teach the queue a smaller one, when less than the hard
    /// limit.
    pub initial: Option<u64>,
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

    fn resource_budget_for(&self, spec: &ResourceDef, known: Option<&ServiceMemory>) -> (u64, u64) {
        const NOTHING_STARTED: u64 = 1 << 20;
        if spec.prepare.is_empty() {
            return (NOTHING_STARTED, NOTHING_STARTED);
        }
        let setting = self.container_memory();
        let remembered = known.and_then(|s| s.limit);
        let base = setting
            .or_else(|| {
                spec.measurable()
                    .then(|| known.and_then(|s| s.start))
                    .flatten()
            })
            .unwrap_or(DEFAULT_SERVICE_MEMORY);
        let limit = base.max(remembered.unwrap_or_default());
        let charge = if spec.release.is_none() || setting.is_some() {
            limit
        } else {
            let unlearned = known
                .and_then(|s| s.initial)
                .or_else(|| remembered.is_none().then_some(DEFAULT_SERVICE_MEMORY))
                .unwrap_or(limit);
            known
                .and_then(|s| s.reservation)
                .unwrap_or(unlearned)
                .min(limit)
        };
        (limit, charge)
    }

    fn resource_budget(&self, name: &str) -> (u64, u64) {
        let spec = &self.project.resource[name].value;
        let sizes = fastgate_base::sync::lock(&self.service_memory);
        self.resource_budget_for(spec, sizes.get(&spec.service.name))
    }

    /// What the queue reserves before ten runs teach it a smaller one, when less than the hard
    /// limit. `None` when the full limit is reserved (explicit setting, remembered kill, or a
    /// limit no larger than [`DEFAULT_SERVICE_MEMORY`]).
    pub fn resource_initial_reservation(&self, name: &str) -> Option<u64> {
        let spec = &self.project.resource[name].value;
        if spec.prepare.is_empty() || spec.release.is_none() || self.container_memory().is_some() {
            return None;
        }
        let sizes = fastgate_base::sync::lock(&self.service_memory);
        let known = sizes.get(&spec.service.name);
        let (limit, _) = self.resource_budget_for(spec, known);
        let initial = known.and_then(|s| s.initial).or_else(|| {
            known
                .and_then(|s| s.limit)
                .is_none()
                .then_some(DEFAULT_SERVICE_MEMORY)
        })?;
        (initial < limit).then_some(initial)
    }

    /// What the service itself may use, including any increase after a memory kill.
    pub fn resource_memory(&self, name: &str) -> u64 {
        self.resource_budget(name).0
    }

    /// What the queue reserves for this run.
    pub fn resource_charge(&self, name: &str) -> u64 {
        self.resource_budget(name).1
    }

    /// The machine's explicit setting. Without it the service determines its own default.
    pub fn container_memory(&self) -> Option<u64> {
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
