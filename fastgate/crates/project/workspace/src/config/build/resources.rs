//! The services of a project: what makes each whole, and which of them a target names.

use crate::config::de::Sourced;
use crate::config::keys::project::{ProjectFile, TargetDef};
use crate::config::keys::resource::ResourceDef;
use crate::select::{Pattern, model::exact};
use fastgate_base::path::project_path;
use fastgate_diag::{Diagnostic, codes::config as code};
use std::collections::BTreeSet;
use std::path::Path;

pub(super) fn check(file: &ProjectFile, faults: &mut Vec<Diagnostic>) {
    for def in file.resource.values() {
        super::services::check(file, def, faults);
    }
}

/// The secrets that the services of `file` have in plain words.
pub(super) fn open_secrets(file: &ProjectFile) -> BTreeSet<String> {
    let vars = file.resource.values().flat_map(|def| {
        let service = &def.value.service;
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
    // Each way that a group asks for a service has a definition, and the plain one comes first.
    let copied: BTreeSet<_> = services
        .clone()
        .filter(|def| def.value.each_test())
        .map(|def| &def.value.service.name)
        .collect();
    let mut told = BTreeSet::new();
    let mut found = Vec::new();
    for def in services {
        let name = &def.value.service.name;
        if !told.insert(name) {
            continue;
        }
        found.extend(super::services::surprises(def, copied.contains(name)));
        if !used.contains(name.as_str()) {
            let why = format!("no test target uses resource `{name}`");
            let warning = Diagnostic::warning(&code::UNUSED_RESOURCE, why);
            let warning = warning.about(format!("service {name}"));
            found.push(def.source.place(warning, &def.key));
        }
    }
    found
}

/// Every service name used directly by any target (including `when: asked` groups and `custom`)
/// or reached transitively via `depends_on`.
fn used_services(file: &ProjectFile) -> BTreeSet<&str> {
    let asked = file
        .target
        .values()
        .filter_map(|target| target.value.resources.as_ref())
        .flatten()
        .map(|name| name.value.as_str());
    file.service_closure(asked)
        .into_iter()
        .map(|key| file.resource[key].value.service.name.as_str())
        .collect()
}
