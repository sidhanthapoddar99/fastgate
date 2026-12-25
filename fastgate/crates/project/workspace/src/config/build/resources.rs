//! The services of a project: what makes each whole, and which of them a target names.

use crate::config::de::Sourced;
use crate::config::keys::project::{ProjectFile, TargetDef};
use crate::config::keys::resource::ResourceDef;
use crate::config::keys::service::Refresh;
use crate::select::{Pattern, model::exact};
use fastgate_base::path::project_path;
use fastgate_diag::{Diagnostic, codes::config as code};
use std::collections::BTreeSet;
use std::path::Path;

pub(super) fn check(file: &ProjectFile, faults: &mut Vec<Diagnostic>) {
    for def in file.resource.values() {
        if let Some(service) = &def.value.service {
            super::services::check(file, def, service, faults);
        }
    }
}

/// The secrets that the services of `file` have in plain words.
pub(super) fn open_secrets(file: &ProjectFile) -> BTreeSet<String> {
    let services = file.resource.values();
    let services = services.filter_map(|def| def.value.service.as_ref());
    let vars = services.flat_map(|service| {
        let env = service.env.iter().map(|(k, v)| (k, &v.value));
        env.chain(&service.args)
    });
    let found = fastgate_base::secret::values(vars.map(|(k, v)| (k.as_str(), v.as_str())));
    found.into_iter().map(str::to_owned).collect()
}

/// The files of the checkout that a resource names as its inputs, with the file that defines it.
pub(super) fn inputs(def: &Sourced<ResourceDef>, root: &Path) -> impl Iterator<Item = Pattern> {
    let file = def.source.file().and_then(Path::to_str);
    let file = file.and_then(|file| project_path(root, file));
    let file = file.map(|file| Pattern::in_file(exact(&file), root));
    def.value.input_patterns(root).into_iter().chain(file)
}

/// Validate an inherited list once on its boundary.
pub(super) fn target(file: &ProjectFile, target: &TargetDef, faults: &mut Vec<Diagnostic>) {
    let Some(list) = target.resources.as_deref().filter(|v| !v.is_empty()) else {
        return;
    };
    let inherited = target
        .boundary
        .as_ref()
        .and_then(|name| file.boundary.get(&name.value))
        .and_then(|boundary| boundary.value.resources.as_ref())
        .and_then(|defaults| defaults.first());
    if inherited.is_none_or(|first| first.source != list[0].source) {
        references(file, list, faults);
    }
}

pub(super) fn references(
    file: &ProjectFile,
    list: &[Sourced<String>],
    faults: &mut Vec<Diagnostic>,
) {
    let mut seen = BTreeSet::new();
    for binding in list {
        let name = &binding.value;
        if !file.resource.contains_key(name) {
            faults.push(binding.diagnostic(
                &code::BAD_VALUE,
                format!("unknown resource `{name}`, define it in .fastgate/resources/{name}.yaml"),
            ));
        } else if !seen.insert(name) {
            faults
                .push(binding.diagnostic(&code::BAD_VALUE, format!("duplicate resource `{name}`")));
        }
    }
}

/// What the services of `file` do that their author may not expect.
pub(in crate::config) fn surprises(file: &ProjectFile) -> Vec<Diagnostic> {
    let used = used_services(file);
    let services = file.resource.values();
    let services = services.filter_map(|def| Some((def, def.value.service.as_ref()?)));
    // Each way that a group asks for a service has a definition, and the plain one comes first.
    let copied: BTreeSet<_> = services
        .clone()
        .filter(|(_, service)| service.refresh == Refresh::EachTest)
        .map(|(_, service)| &service.name)
        .collect();
    let mut told = BTreeSet::new();
    let mut found = Vec::new();
    for (def, service) in services.filter(|(_, service)| told.insert(&service.name)) {
        found.extend(super::services::surprises(
            def,
            service,
            copied.contains(&service.name),
        ));
        if !used.contains(&service.name) {
            found.push(def.source.place(
                Diagnostic::warning(
                    &code::UNUSED_RESOURCE,
                    format!("no test target uses resource `{}`", service.name),
                ),
                &def.key,
            ));
        }
    }
    found
}

/// Every service name used directly by any target (including `when: asked` groups and `custom`)
/// or reached transitively via `depends_on`.
fn used_services(file: &ProjectFile) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut open: Vec<&str> = file
        .target
        .values()
        .filter_map(|target| target.value.resources.as_ref())
        .flatten()
        .map(|name| name.value.as_str())
        .collect();
    while let Some(key) = open.pop() {
        let Some(def) = file.resource.get(key) else {
            continue;
        };
        let Some(service) = &def.value.service else {
            continue;
        };
        if seen.insert(service.name.clone()) {
            open.extend(service.depends_on.iter().map(|dep| dep.value.as_str()));
        }
    }
    seen
}
